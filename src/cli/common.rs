//! CLI arguments, help and handlers for common.
use super::*;

/// The one repository a command works in: `--repo NAME` of the workspace, else the repository of the current
/// directory, which must be one of the workspace (`list_repos`: the root and its accepted submodules; a path that
/// `rejected_paths` names never is). A repository outside the workspace is never used. Without a repository
/// around the current directory the workspace must have exactly one repository.
pub(super) fn selected_repo(root: Option<&Path>, name: Option<&str>) -> Result<RepoRef> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let cwd = std::fs::canonicalize(&cwd).unwrap_or(cwd);
    let top = repo::top_level(&cwd);
    let root = root
        .map(Path::to_path_buf)
        .or_else(|| repo::default_root(&cwd))
        .or_else(|| top.clone())
        .ok_or_else(|| {
            Error::usage(
                "no workspace root: pass --root PATH, run inside a repository, or set STW_ROOT",
            )
        })?;
    if !root.is_dir() {
        return Err(Error::usage(format!(
            "workspace root is not a directory: {}",
            escape_name(&root.to_string_lossy())
        )));
    }
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let repos = repo::list_repos_checked(&root)?;
    let known = || {
        repos
            .iter()
            .map(|r| escape_name(&r.name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if let Some(n) = name {
        let mut matches = repos.iter().filter(|r| r.name == n);
        if let Some(r) = matches.next() {
            if matches.next().is_some() {
                return Err(Error::usage(format!(
                    "ambiguous repository {}; run from the intended checkout without --repo",
                    escape_name(n)
                )));
            }
            return Ok(r.clone());
        }
        let rejected = repo::rejected_paths(&root)
            .into_iter()
            .find(|(p, _)| p.trim_end_matches('/') == n)
            .map(|(p, why)| format!(" ({})", rejected_message(&p, &why)))
            .unwrap_or_default();
        return Err(Error::usage(format!(
            "unknown repository {}{rejected}; the workspace has: {}",
            escape_name(n),
            known()
        )));
    }
    let real = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    match top {
        Some(top) => {
            let top = real(&top);
            repos
                .iter()
                .find(|r| real(&r.path) == top)
                .cloned()
                .ok_or_else(|| {
                    Error::usage(format!(
                        "the repository of the current directory is not part of the workspace {}: pass --repo NAME (the workspace has: {}) or --root PATH",
                        escape_name(&root.to_string_lossy()),
                        known()
                    ))
                })
        }
        None if repos.len() == 1 => Ok(repos[0].clone()),
        None => Err(Error::usage(format!(
            "not inside a repository: pass --repo NAME (the workspace has: {})",
            known()
        ))),
    }
}

/// Options every command shares.
#[derive(Args, Clone)]
pub(super) struct Common {
    /// Print one JSON object instead of text
    #[arg(long)]
    pub(super) json: bool,
    /// Do not talk to GitHub (no pull request data, no fetch)
    #[arg(long)]
    pub(super) offline: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub(super) root: Option<PathBuf>,
    /// Only this repository of the workspace (name as printed by stw); repeatable
    #[arg(long = "repo", value_name = "NAME")]
    pub(super) repos: Vec<String>,
}

pub(super) struct Workspace {
    pub(super) root: String,
    pub(super) repos: Vec<RepoRef>,
    /// `.gitmodules` paths that are not accepted (never in `repos`); empty when repositories were named.
    pub(super) rejected: Vec<(String, String)>,
    pub(super) github: GithubState,
}

/// Notices for the paths of `.gitmodules` that are not accepted: text lines and the JSON field
/// `rejected_paths` (`[{path (escaped), reason}]`).
pub(super) fn rejected_message(p: &str, why: &str) -> String {
    format!("submodule path not accepted: {}: {why}", escape_name(p))
}

pub(super) fn rejected_notices(rejected: &[(String, String)]) -> Vec<String> {
    rejected
        .iter()
        .map(|(p, why)| rejected_message(p, why))
        .collect()
}

pub(super) fn rejected_status_notices(rejected: &[(String, String)]) -> Vec<status::Notice> {
    rejected
        .iter()
        .map(|(p, why)| status::Notice {
            code: "rejected-path",
            source: "submodules",
            repos: Vec::new(),
            repo_path: None,
            message: rejected_message(p, why),
            count: 1,
        })
        .collect()
}

pub(super) fn rejected_json(rejected: &[(String, String)]) -> Value {
    Value::Array(
        rejected
            .iter()
            .map(|(p, why)| json!({"path": escape_name(p), "reason": why}))
            .collect(),
    )
}

pub(super) fn workspace(c: &Common, rules_path: Option<&Path>) -> Result<Workspace> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = c
        .root
        .clone()
        .or_else(|| repo::default_root(&cwd))
        .ok_or_else(|| {
            Error::usage(
                "no workspace root: pass --root PATH, run inside the workspace, or set STW_ROOT",
            )
        })?;
    if !root.is_dir() {
        return Err(Error::usage(format!(
            "workspace root is not a directory: {}",
            root.display()
        )));
    }
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let mut repos = repo::list_repos_checked(&root)?;
    // the rules checkout is handled only by the agent-rules logic, never by the generic loop
    let rules = sync::rules::checkout_path(&root, rules_path);
    repos.retain(|r| std::fs::canonicalize(&r.path).unwrap_or(r.path.clone()) != rules);
    if !c.repos.is_empty() {
        let known: Vec<String> = repos.iter().map(|r| r.name.clone()).collect();
        if let Some(bad) = c.repos.iter().find(|n| !known.contains(n)) {
            return Err(Error::usage(format!(
                "unknown repository {bad:?}; the workspace has: {}",
                known.join(", ")
            )));
        }
        if let Some(ambiguous) = c.repos.iter().find(|name| {
            known
                .iter()
                .filter(|known_name| *known_name == *name)
                .count()
                > 1
        }) {
            return Err(Error::usage(format!(
                "ambiguous repository {}; inspect with stw status PATH; for sync or tidy, use --root PATH without --repo",
                escape_name(ambiguous)
            )));
        }
        repos.retain(|r| c.repos.contains(&r.name));
    }
    let rejected = if c.repos.is_empty() {
        repo::rejected_paths(&root)
    } else {
        Vec::new()
    };
    Ok(Workspace {
        root: root.to_string_lossy().into_owned(),
        repos,
        rejected,
        github: GithubState::discover(c.offline),
    })
}

pub(super) fn manifest_dir(given: Option<PathBuf>) -> Result<PathBuf> {
    given
        .or_else(tidy_apply::default_manifest_dir)
        .ok_or_else(|| {
            Error::usage("no manifest directory: pass --manifest-dir DIR (HOME is not set)")
        })
}

pub(super) fn print_notices(rejected: &[(String, String)]) {
    for n in rejected_notices(rejected) {
        println!("({n})");
    }
}

pub(super) fn escape_name(p: &str) -> String {
    crate::github::reads::escape_untrusted(p, 200).0
}
