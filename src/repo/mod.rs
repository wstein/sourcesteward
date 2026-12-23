//! Workspace discovery and the small repository facts all three commands share.
use std::path::{Path, PathBuf};

use gix::bstr::ByteSlice;
use gix::refs::Category;
use gix::remote::Direction;
use gix::ObjectId;

use crate::error::Result;

pub mod discover;
pub mod worktrees;

/// One repository of the workspace: the root itself or a checked-out submodule.
#[derive(Clone, Debug)]
pub struct RepoRef {
    pub name: String,
    pub path: PathBuf,
}

/// Root choice: `--root`, else the repository (or its superproject) of the current directory,
/// else `$STW_ROOT`. The prototype's hard-coded last resort path is intentionally not copied.
pub fn default_root(cwd: &Path) -> Option<PathBuf> {
    if let Some(repo) = discover::discover(cwd) {
        if let Some(top) = repo.workdir() {
            let top = top.to_path_buf();
            let sup = topmost_superproject(&top);
            if sup != top {
                return Some(sup);
            }
            if top.join(".gitmodules").is_file() || !submodule_paths(&top).is_empty() {
                return Some(top);
            }
        }
    }
    std::env::var_os("STW_ROOT").map(PathBuf::from)
}

/// The levels `topmost_superproject` climbs at most (Go: `workspaceRoot`, `sync.go:215`).
pub const SUPERPROJECT_LEVELS: usize = 16;

/// The top-level superproject of a checkout, found by climbing `superproject_of` up to `SUPERPROJECT_LEVELS` times;
/// `top` itself when it is no submodule checkout. Go: `git rev-parse --show-superproject-working-tree`, repeated.
pub fn topmost_superproject(top: &Path) -> PathBuf {
    let mut cur = top.to_path_buf();
    for _ in 0..SUPERPROJECT_LEVELS {
        match superproject_of(&cur) {
            Some(up) => cur = up,
            None => break,
        }
    }
    cur
}

/// A submodule checkout: the superproject is the nearest repository above it (`discover`: it honors
/// `GIT_CEILING_DIRECTORIES` and the owner check, as git does), provided its index has a gitlink at that path. Only
/// the nearest repository counts, as for `git rev-parse --show-superproject-working-tree`: a repository between the
/// checkout and an outer one that names it ends the search.
fn superproject_of(top: &Path) -> Option<PathBuf> {
    let above = discover::discover(top.parent()?)?;
    let dir = above.workdir()?.to_path_buf();
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let rel = real(top).strip_prefix(real(&dir)).ok()?.to_path_buf();
    submodule_paths(&dir)
        .iter()
        .any(|p| Path::new(p) == rel)
        .then_some(dir)
}

/// Root for `stw add`: the superproject of the repository of `cwd`, else that repository's top level (a
/// workspace without `.gitmodules` yet is a valid target), and only without any repository `$STW_ROOT`.
pub fn add_root(cwd: &Path) -> Option<PathBuf> {
    if let Some(top) = top_level(cwd) {
        return Some(superproject_of(&top).unwrap_or(top));
    }
    std::env::var_os("STW_ROOT").map(PathBuf::from)
}

/// `submodule.*.path` values of `<root>/.gitmodules`. Only `stw add` reads them (it writes the file and the
/// gitlink together); the repositories of a workspace come from `submodule_paths`.
pub fn gitmodules_paths(root: &Path) -> Vec<String> {
    let file = root.join(".gitmodules");
    let Ok(cfg) = gix::config::File::from_path_no_includes(file, gix::config::Source::Worktree)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(sections) = cfg.sections_by_name("submodule") {
        for s in sections {
            if let Some(p) = s.value("path") {
                out.push(p.to_str_lossy().into_owned());
            }
        }
    }
    out
}

/// The paths of the gitlinks (mode 160000, any conflict stage) of the index of the work tree at `root`, in path
/// order, each once: the direct submodules, as Go lists them (`stwsync` `submodules`, `ls-files --stage -z`).
/// `.gitmodules` is not read: a gitlink needs no entry there, a path it names without a gitlink is no
/// repository, and a clone that no gitlink names is never one. Only the repository's own config is read
/// (`open_isolated`); a root that is no repository, or an unreadable index, gives no paths (Go: the run fails
/// with "cannot list the submodules"). A path that is not
/// UTF-8 is listed lossily and is refused by `path_rejection` (charset).
pub fn submodule_paths(root: &Path) -> Vec<String> {
    let Ok(repo) = open_isolated(root) else {
        return Vec::new();
    };
    let Ok(index) = repo.index_or_empty() else {
        return Vec::new();
    };
    let mut out: Vec<String> = index
        .entries()
        .iter()
        .filter(|e| e.mode.is_submodule())
        .map(|e| e.path(&index).to_str_lossy().into_owned())
        .collect();
    // as Go (`sort.Strings`, `slices.Compact`): gix does not sort what it reads, and the copies of a conflicted
    // gitlink (stages 1 to 3) must be adjacent for the compaction
    out.sort();
    out.dedup();
    out
}

/// Why a gitlink path is not accepted as a repository of the workspace; None when it is. The text of the
/// path is untrusted: the rules of `stw add` (`SubPath::parse`: `[A-Za-z0-9._/-]`, relative, no `..`, no `-x`
/// component, no git-special name), no symbolic link among its components, and the real path of an existing
/// directory stays below the real path of the root. The reason does not repeat the path.
pub fn path_rejection(root: &Path, p: &str) -> Option<String> {
    if p.bytes()
        .any(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'/')))
    {
        return Some("rename with git mv; stw handles only [A-Za-z0-9._/-]".into());
    }
    let Ok(sub) = crate::add::SubPath::parse(p) else {
        return Some(
            "not a plain relative path (no empty, '.', '..' or '-x' component, no git-special name)"
                .into(),
        );
    };
    let mut cur = root.to_path_buf();
    for seg in sub.as_str().split('/') {
        cur.push(seg);
        if std::fs::symlink_metadata(&cur).is_ok_and(|m| m.file_type().is_symlink()) {
            return Some("a component is a symbolic link".into());
        }
    }
    if let (Ok(real), Ok(base)) = (std::fs::canonicalize(&cur), std::fs::canonicalize(root)) {
        if !is_below(&real, &base) {
            return Some("the directory is not below the workspace".into());
        }
    }
    None
}

/// The repositories Go lists in one run at most (`repoLimit`, `sync.go:22`); above it the run fails.
pub const REPO_LIMIT: usize = 256;

/// What one depth-first walk over the nested gitlinks finds.
struct Walk {
    repos: Vec<RepoRef>,
    rejected: Vec<(String, String)>,
    seen: Vec<PathBuf>,
    limit: usize,
    exceeded: bool,
    /// Submodule nesting depth of each entry of `repos` (the root is 0).
    depths: Vec<usize>,
    /// Gitlinks of a repository at this depth are not followed (`usize::MAX`: no bound).
    max_depth: usize,
    /// Names (`""` is the root) of the repositories that have gitlinks which the depth bound left out.
    cut: Vec<String>,
}

/// Lists the repository at `dir` (name `rel`, "" for the root's children) and then, depth-first, each checked-out
/// gitlink of its index (Go: `walk`). A gitlink path is checked against the repository that holds it
/// (`path_rejection`), so a nested path never leaves the workspace either; an unchecked-out gitlink has nothing to
/// descend into. A refused path is kept with its path below the root (`outer/inner`).
fn walk(dir: &Path, prefix: &str, depth: usize, w: &mut Walk) {
    let subs = submodule_paths(dir);
    // only a gitlink with a checkout is left out by the bound (an unchecked-out one is never listed)
    if depth >= w.max_depth {
        if subs.iter().any(|p| dir.join(p).join(".git").exists()) {
            w.cut.push(prefix.to_string());
        }
        return;
    }
    for p in subs {
        if w.exceeded {
            return;
        }
        let full = |n: &str| {
            if prefix.is_empty() {
                n.to_string()
            } else {
                format!("{prefix}/{n}")
            }
        };
        if let Some(why) = path_rejection(dir, &p) {
            w.rejected.push((full(&p), why));
            continue;
        }
        let Some(name) = accepted_name(dir, &p) else {
            continue;
        };
        let path = dir.join(&name);
        let real = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !path.join(".git").exists() || w.seen.contains(&real) {
            continue;
        }
        w.seen.push(real);
        let name = full(&name);
        w.repos.push(RepoRef {
            name: name.clone(),
            path: path.clone(),
        });
        w.depths.push(depth + 1);
        if w.repos.len() > w.limit {
            w.exceeded = true;
            return;
        }
        walk(&path, &name, depth + 1, w);
    }
}

fn walk_root(root: &Path, limit: usize, max_depth: usize) -> Walk {
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "root".into());
    let real = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut w = Walk {
        repos: vec![RepoRef {
            name,
            path: root.to_path_buf(),
        }],
        rejected: Vec::new(),
        seen: vec![real],
        limit,
        exceeded: false,
        depths: vec![0],
        max_depth,
        cut: Vec::new(),
    };
    walk(root, "", 0, &mut w);
    w
}

/// The repository at a path as `stw status PATH` lists it: the repositories of `list_repos` with their nesting depth
/// (the repository itself is 0), and the repositories whose gitlinks lie below `max_depth` and are therefore not followed.
#[derive(Debug)]
pub struct Listing {
    pub repos: Vec<RepoRef>,
    /// Parallel to `repos`.
    pub depths: Vec<usize>,
    /// Names (the path below the root, `outer/inner`; `""` is the root itself) of the repositories with gitlinks below
    /// the depth bound.
    pub cut: Vec<String>,
    /// Refused gitlinks encountered within this same walk and bound.
    pub rejected: Vec<(String, String)>,
    /// More than `limit` repositories (`repos` holds at most `limit` + 1).
    pub exceeded: bool,
}

/// `list_repos_limited` with a bound on the nesting depth: gitlinks of a repository at depth `max_depth` are not
/// followed (0 lists the root only).
pub fn list_repos_depth(root: &Path, limit: usize, max_depth: usize) -> Listing {
    let w = walk_root(root, limit, max_depth);
    Listing {
        repos: w.repos,
        depths: w.depths,
        cut: w.cut,
        rejected: w.rejected,
        exceeded: w.exceeded,
    }
}

/// The repositories `stw status DIR` finds below a directory that is no repository itself.
#[derive(Debug, Default)]
pub struct Scan {
    /// The directories that hold a repository (a `.git` entry), with their level below `dir` (a child of `dir` is 1), in
    /// path order, depth-first. A repository is not entered: its submodules come from its gitlinks.
    pub found: Vec<(PathBuf, usize)>,
    /// Directories at level `max_level` + 1 with a `.git` entry: repositories the bound left out.
    pub beyond: bool,
}

/// Looks for repositories below `dir`, at most `max_level` levels down (0 finds nothing). A symlink is not followed, a
/// `.git` directory is not entered, a directory that cannot be read is skipped. Children are visited in byte order of
/// their names.
pub fn scan_repos(dir: &Path, max_level: usize) -> Scan {
    let mut s = Scan::default();
    scan_level(dir, 0, max_level, &mut s);
    s
}

fn scan_level(dir: &Path, level: usize, max_level: usize, s: &mut Scan) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut kids: Vec<(std::ffi::OsString, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.file_name(), e.path()))
        .filter(|(n, _)| n != ".git")
        .collect();
    kids.sort();
    for (_, path) in kids {
        let has_repo = path.join(".git").exists();
        if level + 1 > max_level {
            s.beyond |= has_repo;
        } else if has_repo {
            s.found.push((path, level + 1));
        } else {
            scan_level(&path, level + 1, max_level, s);
        }
    }
}

/// The gitlink paths of the workspace that `path_rejection` refuses, with the reason, in walk order; a nested
/// path is given below the root (`outer/inner`). They are never listed as repositories; the commands report them.
pub fn rejected_paths(root: &Path) -> Vec<(String, String)> {
    walk_root(root, REPO_LIMIT, usize::MAX).rejected
}

/// The normalized name of an accepted gitlink path, else None.
pub fn accepted_name(root: &Path, p: &str) -> Option<String> {
    if path_rejection(root, p).is_some() {
        return None;
    }
    crate::add::SubPath::parse(p)
        .ok()
        .map(|s| s.as_str().to_string())
}

/// The root and every checked-out submodule, nested ones too (a gitlink of the index and a `.git` entry), depth-first
/// in path order, as Go walks them. A path that `path_rejection` refuses is left out (see `rejected_paths`). The name
/// is the normalized path below the root (`outer/inner`); a directory is listed once, and never twice with the
/// root. The list stops at `REPO_LIMIT` + 1 entries; `list_repos_checked` fails there, as Go does.
pub fn list_repos(root: &Path) -> Vec<RepoRef> {
    walk_root(root, REPO_LIMIT, usize::MAX).repos
}

/// `list_repos` with another limit: the repositories found (at most `limit` + 1) and whether there are more than `limit`.
pub fn list_repos_limited(root: &Path, limit: usize) -> (Vec<RepoRef>, bool) {
    let w = walk_root(root, limit, usize::MAX);
    (w.repos, w.exceeded)
}

/// `list_repos`, but a workspace of more than `REPO_LIMIT` repositories is an error (Go: `sync-limit`).
pub fn list_repos_checked(root: &Path) -> Result<Vec<RepoRef>> {
    list_repos_checked_with(root, REPO_LIMIT)
}

/// `list_repos_checked` with another limit.
pub fn list_repos_checked_with(root: &Path, limit: usize) -> Result<Vec<RepoRef>> {
    let (repos, exceeded) = list_repos_limited(root, limit);
    if exceeded {
        return Err(crate::error::Error::usage(format!(
            "the workspace has more than {limit} repositories"
        )));
    }
    Ok(repos)
}

/// `real` lies strictly below `base` (both real paths).
pub fn is_below(real: &Path, base: &Path) -> bool {
    real.starts_with(base) && real != base
}

/// Name and email written to reflogs when neither the environment nor the Git config names a committer.
pub const FALLBACK_NAME: &str = "stw";
pub const FALLBACK_EMAIL: &str = "stw@localhost";

/// Open a repository. The identity for reflog entries is resolved in this order:
/// 1. `GIT_COMMITTER_NAME` and `GIT_COMMITTER_EMAIL`, only when both are set and non-empty. If only one is
///    usable (or one is empty), both are ignored, and so is the `EMAIL` variable, so no half-mixed identity appears;
/// 2. `committer.*`, then `user.*` of the Git config (as gix resolves them);
/// 3. the fallback `stw <stw@localhost>`, which lives in memory only: it is never written to a config, and stw
///    creates no commits.
pub fn open(path: &Path) -> Result<gix::Repository> {
    let usable = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    let env_identity = usable("GIT_COMMITTER_NAME") && usable("GIT_COMMITTER_EMAIL");
    let mut repo = if env_identity {
        gix::open(path)?
    } else {
        let mut perms = gix::open::Permissions::default();
        perms.env.identity = gix::sec::Permission::Deny;
        gix::open_opts(path, gix::open::Options::default().permissions(perms))?
    };
    repo.committer_or_set_fallback(FALLBACK_NAME, FALLBACK_EMAIL)?;
    drop_filter_drivers(&mut repo)?;
    Ok(repo)
}

/// Open for commit creation, where the caller requires an explicit Git identity.
pub(crate) fn open_for_commit(path: &Path) -> Result<gix::Repository> {
    let mut repo = gix::open(path)?;
    drop_filter_drivers(&mut repo)?;
    Ok(repo)
}

/// Open a repository reading only its own config files (no user, no system config, no environment
/// selectors). For `stw add`, which inspects a fresh clone and the workspace before any git program runs.
pub fn open_isolated(path: &Path) -> Result<gix::Repository> {
    Ok(gix::open_opts(path, gix::open::Options::isolated())?)
}

/// The top level of the work tree that contains `dir`, if there is one.
pub fn top_level(dir: &Path) -> Option<PathBuf> {
    discover::discover(dir).and_then(|r| r.workdir().map(Path::to_path_buf))
}

/// Forget every `filter.<name>.*` driver of the (in-memory) configuration. gix would start the `clean`,
/// `smudge` or `process` program named there (also from the repository's own config) while it compares a
/// worktree file with the index; stw's reads start no program. Files with a `filter=` attribute are then
/// compared unconverted, so a driver that rewrites content (git-lfs, keyword expansion) can make such a
/// file look modified. Nothing is written to any config file.
fn drop_filter_drivers(repo: &mut gix::Repository) -> Result<()> {
    let mut snapshot = repo.config_snapshot_mut();
    let file: &mut gix::config::File = &mut snapshot;
    let subsections: Vec<Option<gix::bstr::BString>> = file
        .sections_by_name("filter")
        .into_iter()
        .flatten()
        .map(|s| s.header().subsection_name().map(ToOwned::to_owned))
        .collect();
    for sub in subsections {
        while file
            .remove_section("filter", sub.as_ref().map(|b| b.as_ref()))
            .is_some()
        {}
    }
    snapshot.commit()?;
    Ok(())
}

/// `owner/repo` of origin when its host is exactly `github.com` (any scheme, also `git@github.com:o/r`).
pub fn slug(repo: &gix::Repository) -> Option<String> {
    let remote = repo.find_remote("origin").ok()?;
    let url = remote.url(Direction::Fetch)?;
    if !url.host()?.eq_ignore_ascii_case("github.com") {
        return None;
    }
    let path = url.path.to_str_lossy();
    let rest = path.trim_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    if rest.is_empty() {
        None
    } else {
        Some(rest.to_string())
    }
}

/// Base ref of the repository: target of `refs/remotes/origin/HEAD`, else origin/main, origin/master.
pub fn base_ref(repo: &gix::Repository) -> Option<String> {
    if let Ok(Some(r)) = repo.try_find_reference("refs/remotes/origin/HEAD") {
        if let gix::refs::TargetRef::Symbolic(name) = r.target() {
            return Some(name.as_bstr().to_str_lossy().into_owned());
        }
    }
    for cand in ["refs/remotes/origin/main", "refs/remotes/origin/master"] {
        if matches!(repo.try_find_reference(cand), Ok(Some(_))) {
            return Some(cand.to_string());
        }
    }
    None
}

pub fn resolve(repo: &gix::Repository, full_ref: &str) -> Option<ObjectId> {
    let mut r = repo.try_find_reference(full_ref).ok()??;
    r.peel_to_id().ok().map(|i| i.detach())
}

/// Number of commits reachable from `include` and not from `exclude`.
pub fn count_range(repo: &gix::Repository, include: ObjectId, exclude: ObjectId) -> Result<usize> {
    let walk = repo.rev_walk([include]).with_hidden([exclude]).all()?;
    let mut n = 0;
    for info in walk {
        info?;
        n += 1;
    }
    Ok(n)
}

/// The commits that `.git/shallow` lists. For git each of them has no parents, whether its parents are in the object
/// database or not (`git log` stops there). Empty in a full clone.
pub fn shallow_boundary(repo: &gix::Repository) -> Result<std::collections::HashSet<ObjectId>> {
    Ok(repo
        .shallow_commits()?
        .map(|list| list.iter().copied().collect())
        .unwrap_or_default())
}

/// A commit at the boundary of a shallow clone: one that `listed` names (a merge commit too), or one with a parent that is
/// not in the object database. What is behind it is not known, and a non-merge one has no patch to read.
pub fn at_boundary(
    repo: &gix::Repository,
    listed: &std::collections::HashSet<ObjectId>,
    id: ObjectId,
) -> Result<bool> {
    if listed.contains(&id) {
        return Ok(true);
    }
    let c = repo.find_commit(id)?;
    let missing = c.parent_ids().any(|p| !repo.has_object(p.detach()));
    Ok(missing)
}

/// The parents `git` follows from `id` in a shallow clone: none from a boundary commit, and none that are missing.
fn walkable_parents(
    repo: &gix::Repository,
    listed: &std::collections::HashSet<ObjectId>,
    id: ObjectId,
) -> Result<Vec<ObjectId>> {
    if listed.contains(&id) {
        return Ok(Vec::new());
    }
    Ok(repo
        .find_commit(id)?
        .parent_ids()
        .map(|p| p.detach())
        .filter(|p| repo.has_object(*p))
        .collect())
}

fn reachable_grafted(
    repo: &gix::Repository,
    listed: &std::collections::HashSet<ObjectId>,
    tip: ObjectId,
    hidden: &std::collections::HashSet<ObjectId>,
) -> Result<Vec<ObjectId>> {
    let mut seen = std::collections::HashSet::new();
    let mut queue = std::collections::VecDeque::from([tip]);
    let mut out = Vec::new();
    while let Some(id) = queue.pop_front() {
        if hidden.contains(&id) || !seen.insert(id) {
            continue;
        }
        out.push(id);
        queue.extend(walkable_parents(repo, listed, id)?);
    }
    Ok(out)
}

/// `git rev-list include ^exclude` as `git` sees it in this clone: in a shallow clone a commit that `.git/shallow` lists has
/// no parents on either side, so the commits behind it are neither counted nor hidden (the walk of gix hides them all
/// where the object database still holds them). In a full clone the walk of gix.
pub fn range_commits(
    repo: &gix::Repository,
    include: ObjectId,
    exclude: ObjectId,
) -> Result<Vec<ObjectId>> {
    let listed = shallow_boundary(repo)?;
    if listed.is_empty() {
        let mut out = Vec::new();
        for info in repo.rev_walk([include]).with_hidden([exclude]).all()? {
            out.push(info?.id);
        }
        return Ok(out);
    }
    let hidden: std::collections::HashSet<ObjectId> =
        reachable_grafted(repo, &listed, exclude, &Default::default())?
            .into_iter()
            .collect();
    reachable_grafted(repo, &listed, include, &hidden)
}

/// `range_commits(..).len()`.
pub fn range_len(repo: &gix::Repository, include: ObjectId, exclude: ObjectId) -> Result<usize> {
    Ok(range_commits(repo, include, exclude)?.len())
}

/// True if `a` is reachable from `b` (or equal).
pub fn is_ancestor(repo: &gix::Repository, a: ObjectId, b: ObjectId) -> Result<bool> {
    if a == b {
        return Ok(true);
    }
    // Grafted or replaced history can change without changing a commit id. Use the actual walk
    // for such repositories. A missing candidate is also left to the ordinary walk.
    let replacement_refs = repo.references().map_or(true, |refs| {
        refs.prefixed("refs/replace/")
            .map_or(true, |mut refs| refs.next().is_some())
    });
    if repo.shallow_commits()?.is_some()
        || replacement_refs
        || !repo.has_object(a)
        || !repo.has_object(b)
    {
        return walk_ancestor(repo, a, b);
    }
    let cached = ANCESTRY.with(|cache| {
        let mut cache = cache.borrow_mut();
        let path = repo.common_dir();
        if cache.as_ref().is_none_or(|graph| graph.path != path) {
            *cache = Some(AncestryGraph {
                path: path.to_path_buf(),
                nodes: Default::default(),
            });
        }
        cache
            .as_mut()
            .expect("graph initialized")
            .contains(repo, a, b)
    });
    // An incomplete graph can still answer a query that reaches its ancestor before the error.
    cached.or_else(|_| walk_ancestor(repo, a, b))
}

fn walk_ancestor(repo: &gix::Repository, a: ObjectId, b: ObjectId) -> Result<bool> {
    for info in repo.rev_walk([b]).all()? {
        if info?.id == a {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Cache the immutable parent lists for the current repository on this command's thread.
/// Shallow or replaced graphs bypass this cache, and a failed object read is never cached.
struct AncestryGraph {
    path: PathBuf,
    nodes: std::collections::HashMap<ObjectId, Vec<ObjectId>>,
}

thread_local! {
    static ANCESTRY: std::cell::RefCell<Option<AncestryGraph>> = const { std::cell::RefCell::new(None) };
}

impl AncestryGraph {
    fn parents(&mut self, repo: &gix::Repository, id: ObjectId) -> Result<&[ObjectId]> {
        use std::collections::hash_map::Entry;
        let parents = match self.nodes.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(
                repo.find_commit(id)?
                    .parent_ids()
                    .map(|p| p.detach())
                    .collect(),
            ),
        };
        Ok(parents)
    }

    fn contains(&mut self, repo: &gix::Repository, a: ObjectId, b: ObjectId) -> Result<bool> {
        use std::collections::{HashSet, VecDeque};
        let mut known_ancestors = HashSet::new();
        let mut from_a = VecDeque::from([a]);
        let mut from_b = VecDeque::from([b]);
        let mut seen_b = HashSet::new();
        while let Some(id) = from_b.pop_front() {
            if id == a {
                return Ok(true);
            }
            if !seen_b.insert(id) {
                continue;
            }
            // Read at most one more parent list on the a side for each new node on the b side.
            // A proper ancestor of a cannot reach a in an acyclic commit graph, regardless of dates.
            if let Some(other) = from_a.pop_front() {
                for &parent in self.parents(repo, other)? {
                    if known_ancestors.insert(parent) {
                        from_a.push_back(parent);
                    }
                }
            }
            // Prune just this path, since another parent of a merge can still reach a.
            if !known_ancestors.contains(&id) {
                from_b.extend(self.parents(repo, id)?.iter().copied());
            }
        }
        Ok(false)
    }
}

/// Local branches: (short name, tip).
pub fn local_branches(repo: &gix::Repository) -> Result<Vec<(String, ObjectId)>> {
    let mut out = Vec::new();
    let platform = repo.references()?;
    for r in platform.local_branches()? {
        let mut r = r?;
        let name = r.name().as_bstr().to_str_lossy().into_owned();
        let short = name
            .strip_prefix("refs/heads/")
            .unwrap_or(&name)
            .to_string();
        if let Ok(id) = r.peel_to_id() {
            out.push((short, id.detach()));
        }
    }
    out.sort();
    Ok(out)
}

/// Upstream facts of a local branch.
#[derive(Clone, Debug, Default)]
pub struct Upstream {
    /// `origin/main`, when the tracking ref exists.
    pub short: Option<String>,
    /// Name of the configured upstream even when its tracking ref is gone (git's `%(upstream:short)`).
    pub name: Option<String>,
    pub tip: Option<ObjectId>,
    /// The tracking ref name is known (remote configured) but the ref is missing: git's `[gone]`.
    pub gone: bool,
}

pub fn upstream_of(repo: &gix::Repository, branch: &str) -> Upstream {
    let full = format!("refs/heads/{branch}");
    let Ok(name) = gix::refs::FullName::try_from(full.as_str()) else {
        return Upstream::default();
    };
    match repo.branch_remote_tracking_ref_name(name.as_ref(), Direction::Fetch) {
        Some(Ok(tracking)) => {
            let t = tracking.as_bstr().to_str_lossy().into_owned();
            match resolve(repo, &t) {
                Some(tip) => {
                    let short = t
                        .strip_prefix("refs/remotes/")
                        .map(str::to_string)
                        .unwrap_or(t);
                    Upstream {
                        short: Some(short.clone()),
                        name: Some(short),
                        tip: Some(tip),
                        gone: false,
                    }
                }
                None => {
                    let short = t
                        .strip_prefix("refs/remotes/")
                        .map(str::to_string)
                        .unwrap_or(t);
                    Upstream {
                        short: None,
                        name: Some(short),
                        tip: None,
                        gone: true,
                    }
                }
            }
        }
        // no remote-tracking ref can exist (remote is a URL, or no merge ref): git reports no upstream
        _ => Upstream {
            short: None,
            name: None,
            tip: None,
            gone: false,
        },
    }
}

/// Short branch name for a full ref name, if it is a local branch.
pub fn branch_short(full: &gix::refs::FullNameRef) -> Option<String> {
    match full.category_and_short_name() {
        Some((Category::LocalBranch, s)) => Some(s.to_str_lossy().into_owned()),
        _ => None,
    }
}

/// At most this many repositories are worked on at once (the bound of the Go `stw status`).
pub const MAX_PARALLEL: usize = 16;

/// `f` on every item, at most `limit` at a time; the results are in the order of `items`.
pub fn par_map<I: Sync, T: Send>(items: &[I], limit: usize, f: impl Fn(&I) -> T + Sync) -> Vec<T> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let out: std::sync::Mutex<Vec<Option<T>>> =
        std::sync::Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..limit.max(1).min(items.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some(item) = items.get(i) else { break };
                let v = f(item);
                out.lock().unwrap()[i] = Some(v);
            });
        }
    });
    out.into_inner()
        .unwrap()
        .into_iter()
        .map(|v| v.expect("worker finished"))
        .collect()
}

/// Run `f` on every item of `list`, at most `MAX_PARALLEL` at a time, and give the items back in order.
pub fn for_each_mut<T: Send>(list: Vec<T>, f: impl Fn(&mut T) + Sync) -> Vec<T> {
    let cells: Vec<std::sync::Mutex<T>> = list.into_iter().map(std::sync::Mutex::new).collect();
    par_map(&cells, MAX_PARALLEL, |c| f(&mut c.lock().unwrap()));
    cells.into_iter().map(|c| c.into_inner().unwrap()).collect()
}

/// Run `f` for every repository, at most `MAX_PARALLEL` at a time; results keep the repository order.
pub fn for_each<T: Send>(list: &[RepoRef], f: impl Fn(&RepoRef) -> T + Sync) -> Vec<T> {
    par_map(list, MAX_PARALLEL, f)
}

#[cfg(test)]
mod ancestry_tests {
    use super::*;

    fn commit(
        repo: &gix::Repository,
        parent: Option<ObjectId>,
        time: i64,
        message: &str,
    ) -> ObjectId {
        let who = gix::actor::Signature {
            name: "T".into(),
            email: "t@example.com".into(),
            time: gix::date::Time::new(time, 0),
        };
        repo.write_object(&gix::objs::Commit {
            tree: repo.empty_tree().id,
            parents: parent.into_iter().collect(),
            author: who.clone(),
            committer: who,
            encoding: None,
            message: message.into(),
            extra_headers: Vec::new(),
        })
        .unwrap()
        .detach()
    }

    #[test]
    fn ancestry_prunes_only_a_path_that_cannot_reach_the_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let root = commit(&repo, None, 1_700_000_000, "root");
        let a = commit(&repo, Some(root), 1_500_000_000, "candidate");
        let who = gix::actor::Signature {
            name: "T".into(),
            email: "t@example.com".into(),
            time: gix::date::Time::new(1_600_000_000, 0),
        };
        let merged = repo
            .write_object(&gix::objs::Commit {
                tree: repo.empty_tree().id,
                parents: [root, a].into_iter().collect(),
                author: who.clone(),
                committer: who,
                encoding: None,
                message: "merge".into(),
                extra_headers: Vec::new(),
            })
            .unwrap()
            .detach();
        assert!(is_ancestor(&repo, a, merged).unwrap());
        assert!(!is_ancestor(&repo, merged, a).unwrap());
    }

    #[test]
    #[ignore = "extended native Git parity and timing fixture"]
    fn ancestry_extended_graph_parity_and_timing() {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let mut seed = 0x1234_5678_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            (seed >> 32) as usize
        };
        let mut nodes = Vec::new();
        for n in 0..120 {
            let parents: Vec<ObjectId> = if n < 4 {
                vec![]
            } else {
                let a = nodes[next() % n];
                let b = nodes[next() % n];
                if n % 3 == 0 && a != b {
                    vec![a, b]
                } else {
                    vec![a]
                }
            };
            let who = gix::actor::Signature {
                name: "T".into(),
                email: "t@example.com".into(),
                time: gix::date::Time::new(1_500_000_000 + (next() % 200_000_000) as i64, 0),
            };
            nodes.push(
                repo.write_object(&gix::objs::Commit {
                    tree: repo.empty_tree().id,
                    parents: parents.into_iter().collect(),
                    author: who.clone(),
                    committer: who,
                    encoding: None,
                    message: format!("node {n}").into(),
                    extra_headers: Vec::new(),
                })
                .unwrap()
                .detach(),
            );
        }
        for _ in 0..1440 {
            let (a, b) = (nodes[next() % nodes.len()], nodes[next() % nodes.len()]);
            let code = std::process::Command::new("git")
                .current_dir(dir.path())
                .args([
                    "merge-base",
                    "--is-ancestor",
                    &a.to_string(),
                    &b.to_string(),
                ])
                .status()
                .unwrap()
                .code();
            assert!(matches!(code, Some(0 | 1)));
            assert_eq!(is_ancestor(&repo, a, b).unwrap(), code == Some(0));
        }
        let mut tip = commit(&repo, None, 1_700_000_000, "long base");
        for n in 0..20_000 {
            tip = commit(&repo, Some(tip), 1_700_000_001 + n, "history");
        }
        let changes: Vec<_> = (0..12)
            .map(|n| commit(&repo, Some(tip), 1_700_030_000, &format!("change {n}")))
            .collect();
        let branches: Vec<_> = (0..5)
            .map(|n| commit(&repo, Some(tip), 1_700_030_001, &format!("branch {n}")))
            .collect();
        let start = std::time::Instant::now();
        for change in changes {
            for branch in &branches {
                assert!(!is_ancestor(&repo, change, *branch).unwrap());
                assert!(!is_ancestor(&repo, *branch, change).unwrap());
            }
        }
        eprintln!(
            "20k commits / 12 changes / 5 branches / 120 queries: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn ancestry_agrees_with_git_when_descendants_have_older_dates() {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let base = commit(&repo, None, 1_700_000_000, "base");
        let sibling = commit(&repo, Some(base), 1_700_000_001, "sibling");
        let mut tip = base;
        for n in 0..300 {
            tip = commit(&repo, Some(tip), 1_500_000_000 + n, "descendant");
        }
        for (a, b, expected) in [
            (base, tip, true),
            (tip, base, false),
            (sibling, tip, false),
            (tip, tip, true),
        ] {
            let git = std::process::Command::new("git")
                .current_dir(dir.path())
                .args([
                    "merge-base",
                    "--is-ancestor",
                    &a.to_string(),
                    &b.to_string(),
                ])
                .status()
                .unwrap();
            assert_eq!(git.code(), Some(if expected { 0 } else { 1 }));
            assert_eq!(
                is_ancestor(&repo, a, b).unwrap(),
                expected,
                "{a} ancestor of {b}"
            );
        }
    }
}
