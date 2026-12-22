//! `stw status PATH..`: the repositories at the given paths (a repository with its nested submodules, depth-first, or the
//! repositories found below a directory) in one line each, with the stack of the current branch. The rows are those of
//! `stw status` (same `RepoStatus`, same attention reasons, same notices); this module adds the stack, the one-line text
//! and the additive JSON fields. Read-only.
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::error::{Error, Result};
use crate::repo::{self, RepoRef};
use crate::status::{self, Notice, RepoStatus, Source};

/// Default and bounds of `--depth` (how many levels below a scanned directory repositories and their submodules are
/// listed; 0 lists nothing).
pub const DEFAULT_DEPTH: usize = 16;
pub const MAX_DEPTH: usize = 64;
/// Bounds of `--limit` (the repositories of a run); the default is `repo::REPO_LIMIT`.
pub const MAX_LIMIT: usize = 1024;

/// What a scan of a directory was asked for (`--depth`, `--limit`, `--timeout`).
#[derive(Clone, Copy, Debug)]
pub struct ScanOpts {
    pub depth: usize,
    pub limit: usize,
    /// The overall deadline of the GitHub reads (`--timeout`), whole seconds.
    pub timeout_secs: u64,
}

/// One repository of a `status PATH..` run.
#[derive(Clone, Debug)]
pub struct Target {
    pub repo: RepoRef,
    /// The repository that was named or found; the gitlink state of a submodule is read against it.
    pub top: PathBuf,
    /// Submodule nesting depth below `top` (`top` itself is 0).
    pub depth: usize,
    /// Path relative to the current directory (see `key_of`).
    pub key: String,
}

/// What the PATH arguments came to.
#[derive(Debug, Default)]
pub struct Resolved {
    pub targets: Vec<Target>,
    /// Paths of `.gitmodules` that are not accepted, below the key of their repository.
    pub rejected: Vec<(String, String)>,
    /// Keys of the repositories whose submodules the depth bound left out.
    pub cut: Vec<String>,
    /// Keys of the scanned directories with repositories below the depth bound.
    pub beyond: Vec<String>,
    /// Scanned directories in which no repository was found, with whether the directory is a bare repository.
    pub empty: Vec<(String, bool)>,
    /// Set when at least one PATH is a directory that was scanned.
    pub scan: Option<(usize, usize)>,
}

/// Escape non-UTF-8 path bytes and literal backslashes so two different paths cannot share a display key.
fn key_path(path: &Path) -> String {
    #[cfg(unix)]
    {
        use std::fmt::Write;
        use std::os::unix::ffi::OsStrExt;
        let mut text = String::new();
        for chunk in path.as_os_str().as_bytes().utf8_chunks() {
            text.push_str(&chunk.valid().replace('\\', "\\\\"));
            for byte in chunk.invalid() {
                let _ = write!(text, "\\x{byte:02x}");
            }
        }
        text
    }
    #[cfg(not(unix))]
    crate::output::p2s(path)
}

/// The key of a repository: its path relative to the current directory (`.` for the directory itself, `..` components
/// for a repository next to it), the absolute path when `absolute` (the argument was absolute) and it lies outside the
/// current directory. Both paths are canonical.
pub fn key_of(real: &Path, cwd: &Path, absolute: bool) -> String {
    if let Ok(rel) = real.strip_prefix(cwd) {
        return if rel.as_os_str().is_empty() {
            ".".into()
        } else {
            key_path(rel)
        };
    }
    if absolute {
        return key_path(real);
    }
    let a: Vec<_> = real.components().collect();
    let b: Vec<_> = cwd.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let mut relative = PathBuf::new();
    for _ in common..b.len() {
        relative.push("..");
    }
    for part in &a[common..] {
        relative.push(part.as_os_str());
    }
    key_path(&relative)
}

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// The repositories of the PATH arguments, in the order of the arguments. A PATH that holds a repository (a `.git`
/// entry: a checkout or a linked worktree) is that repository with its nested submodules; any other directory is
/// scanned for repositories below it (`depth` levels, `repo::scan_repos`), each with its submodules. A repository named
/// more than once (the same path, a symlink to it, a submodule of an earlier repository) is listed at its first
/// mention. A PATH that does not exist, is no directory or cannot be read is a usage error before anything is read.
/// `rules` is the agent-rules checkout, which is never listed unless it is named.
pub fn resolve(
    paths: &[PathBuf],
    cwd: &Path,
    depth: Option<usize>,
    limit: Option<usize>,
    rules: &Path,
) -> Result<Resolved> {
    let cwd = canon(cwd);
    struct Arg {
        real: PathBuf,
        absolute: bool,
        repo: bool,
    }
    let mut args = Vec::new();
    for p in paths {
        let shown = p.display();
        let real = std::fs::canonicalize(cwd.join(p))
            .map_err(|e| Error::usage(format!("PATH {shown}: {e}")))?;
        if !real.is_dir() {
            return Err(Error::usage(format!("PATH {shown} is not a directory")));
        }
        if let Err(e) = std::fs::read_dir(&real) {
            return Err(Error::usage(format!("PATH {shown} cannot be read: {e}")));
        }
        args.push(Arg {
            repo: real.join(".git").exists(),
            real,
            absolute: p.is_absolute(),
        });
    }
    let scanned = args.iter().any(|a| !a.repo);
    if !scanned && (depth.is_some() || limit.is_some()) {
        let flag = if depth.is_some() {
            "--depth"
        } else {
            "--limit"
        };
        return Err(Error::usage(format!(
            "{flag} applies only when a PATH is a directory that is scanned for repositories; every PATH here is a repository"
        )));
    }
    let (depth, limit) = (
        depth.unwrap_or(DEFAULT_DEPTH),
        limit.unwrap_or(repo::REPO_LIMIT),
    );
    let mut out = Resolved {
        scan: scanned.then_some((depth, limit)),
        ..Default::default()
    };
    let mut seen: Vec<PathBuf> = Vec::new();
    let explicit: Vec<PathBuf> = args
        .iter()
        .filter(|a| a.repo)
        .map(|a| a.real.clone())
        .collect();
    let mut add =
        |top: &Path, max_depth: usize, absolute: bool, out: &mut Resolved| -> Result<()> {
            // the walk stops at `limit` + 1 repositories: when it has more, the count below fails
            let l = repo::list_repos_depth(top, limit, max_depth);
            let key = |p: &Path| key_of(&canon(p), &cwd, absolute);
            for (r, d) in l.repos.iter().zip(&l.depths) {
                let real = canon(&r.path);
                if seen.contains(&real) {
                    continue;
                }
                if *d > 0 && real == *rules && !explicit.contains(&real) {
                    continue;
                }
                seen.push(real.clone());
                out.targets.push(Target {
                    repo: r.clone(),
                    top: top.to_path_buf(),
                    depth: *d,
                    key: key(&r.path),
                });
            }
            for c in &l.cut {
                let k = key(&top.join(c));
                if !out.cut.contains(&k) {
                    out.cut.push(k);
                }
            }
            let top_key = key(top);
            for (p, why) in l.rejected {
                let shown = if top_key == "." {
                    p
                } else {
                    format!("{top_key}/{p}")
                };
                if !out.rejected.iter().any(|(q, _)| *q == shown) {
                    out.rejected.push((shown, why));
                }
            }
            if out.targets.len() > limit {
                return Err(Error::usage(format!(
                    "the paths hold more than {limit} repositories"
                )));
            }
            Ok(())
        };
    for a in &args {
        if a.repo {
            // a repository that is named is listed even when it is the agent-rules checkout
            add(&a.real, usize::MAX, a.absolute, &mut out)?;
            continue;
        }
        let s = repo::scan_repos(&a.real, depth);
        if s.found.is_empty() && !s.beyond {
            let bare = a.real.join("HEAD").is_file() && a.real.join("objects").is_dir();
            let entry = (key_of(&a.real, &cwd, a.absolute), bare);
            if !out.empty.contains(&entry) {
                out.empty.push(entry);
            }
        }
        if s.beyond {
            let k = key_of(&a.real, &cwd, a.absolute);
            if !out.beyond.contains(&k) {
                out.beyond.push(k);
            }
        }
        for (dir, level) in s.found {
            if canon(&dir) == *rules {
                continue;
            }
            add(&dir, depth.saturating_sub(level), a.absolute, &mut out)?;
        }
    }
    Ok(out)
}

/// The stack of the current branch: the chain of local upstreams (`branch.<b>.remote` is `.` and `branch.<b>.merge` is
/// `refs/heads/<parent>`), the top-most local parent first, the current branch last. Upstream links only (README).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackFacts {
    /// None when the current branch has no local parent.
    pub chain: Option<Vec<String>>,
    /// Branches of the repository that have a local parent.
    pub links: usize,
    /// The branch at which the chain met itself.
    pub cycle_at: Option<String>,
}

/// The branches in a chain are followed at most this far (as the spike).
const CHAIN_LIMIT: usize = 64;

/// The local parent of `branch`, if it has one.
fn local_parent(cfg: &gix::config::Snapshot<'_>, branch: &str) -> Option<String> {
    let remote = cfg.string(format!("branch.{branch}.remote").as_str())?;
    if remote.as_slice() != b"." {
        return None;
    }
    let merge = cfg.string(format!("branch.{branch}.merge").as_str())?;
    let merge = String::from_utf8_lossy(merge.as_slice()).into_owned();
    merge
        .strip_prefix("refs/heads/")
        .filter(|p| !p.is_empty())
        .map(str::to_string)
}

pub fn stack_of(repo: &gix::Repository, branch: &str) -> StackFacts {
    let cfg = repo.config_snapshot();
    let configured_links = || -> Result<usize> {
        let references = repo.references()?;
        let mut count = 0;
        for reference in references.local_branches()? {
            let reference = reference?;
            let name = reference.name().as_bstr().to_string();
            if let Some(branch) = name.strip_prefix("refs/heads/") {
                count += usize::from(local_parent(&cfg, branch).is_some());
            }
        }
        Ok(count)
    };
    let links = configured_links().unwrap_or(0);
    let mut chain = vec![branch.to_string()];
    let mut seen = vec![branch.to_string()];
    let mut cur = branch.to_string();
    let mut cycle_at = None;
    for _ in 0..CHAIN_LIMIT {
        let Some(parent) = local_parent(&cfg, &cur) else {
            break;
        };
        chain.insert(0, parent.clone());
        if seen.contains(&parent) {
            cycle_at = Some(parent);
            break;
        }
        seen.push(parent.clone());
        cur = parent;
    }
    StackFacts {
        chain: (chain.len() > 1).then_some(chain),
        links,
        cycle_at,
    }
}

/// The notices only `status PATH` has: a stack that meets itself, the repositories whose submodules the depth bound left
/// out (`cut`: their keys) and the scanned directories with repositories below the bound (`beyond`: their keys).
pub fn extra_notices(
    list: &[RepoStatus],
    cut: &[String],
    beyond: &[String],
    empty: &[(String, bool)],
    depth: usize,
) -> Vec<Notice> {
    let mut v = Vec::new();
    for s in list {
        if let Some(at) = s.stack.as_ref().and_then(|k| k.cycle_at.as_deref()) {
            let name = status::escape_for_text(s.label());
            v.push(Notice {
                code: "stack-cycle",
                source: "stack",
                repos: vec![name.clone()],
                message: format!("{name}: stack cycle at {}", status::escape_for_text(at)),
                count: 1,
            });
        }
    }
    for c in cut {
        let name = status::escape_for_text(c);
        v.push(Notice {
            code: "depth-limit",
            source: "submodules",
            repos: vec![name.clone()],
            message: format!("{name}: submodules below depth {depth} not listed"),
            count: 1,
        });
    }
    for (key, bare) in empty {
        let name = status::escape_for_text(key);
        let why = if *bare {
            " (a bare repository has no work tree and is not listed)"
        } else {
            ""
        };
        v.push(Notice {
            code: "no-repositories",
            source: "scan",
            repos: vec![name.clone()],
            message: format!("{name}: no repository found{why}"),
            count: 1,
        });
    }
    for b in beyond {
        let name = status::escape_for_text(b);
        v.push(Notice {
            code: "depth-limit",
            source: "scan",
            repos: vec![name.clone()],
            message: format!("{name}: repositories below depth {depth} not listed"),
            count: 1,
        });
    }
    v
}

/// The additive fields of `status PATH` on the document of `status::to_json`: `options.depth/limit/timeout` when a
/// directory was scanned and per repository `kind`, `depth`, `stack`. Nothing else changes.
pub fn add_json(doc: &mut Value, list: &[RepoStatus], scan: Option<&ScanOpts>) {
    if let (Some(scan), Some(Value::Object(o))) = (scan, doc.get_mut("options")) {
        o.insert("depth".into(), json!(scan.depth));
        o.insert("limit".into(), json!(scan.limit));
        o.insert("timeout".into(), json!(scan.timeout_secs));
    }
    let Some(Value::Array(repos)) = doc.get_mut("repos") else {
        return;
    };
    for (r, s) in repos.iter_mut().zip(list) {
        let Value::Object(m) = r else { continue };
        m.insert(
            "kind".into(),
            json!(if s.depth == 0 { "root" } else { "submodule" }),
        );
        m.insert("depth".into(), json!(s.depth));
        m.insert(
            "stack".into(),
            s.stack
                .as_ref()
                .map_or(Value::Null, |k| json!({"chain": k.chain, "links": k.links})),
        );
    }
}

/// Why a GitHub read failed, as one word (the Rust client has no typed error: the class is read from its message).
pub fn classify(message: &str) -> &'static str {
    if message.starts_with("deadline:") {
        return "timeout";
    }
    // only the start of the message is read: the rest names the request path (a slug can contain any word)
    let Some(m) = message.strip_prefix("GitHub API ") else {
        return "error";
    };
    if m.starts_with("HTTP 401") {
        "unauthorized"
    } else if m.starts_with("HTTP 403") {
        "forbidden"
    } else if m.starts_with("HTTP 404") {
        "not-found"
    } else if m.starts_with("HTTP 429") {
        "rate-limited"
    } else if m.starts_with("sent unreadable JSON") || m.starts_with("sent an unexpected") {
        "unreadable"
    } else if m.starts_with("unreachable") {
        "unreachable"
    } else {
        "error"
    }
}

fn number(s: Source) -> String {
    match s {
        Source::Read {
            open, truncated, ..
        } => format!("{open}{}", if truncated { "+" } else { "" }),
        Source::Failed => "?".into(),
        Source::NotRead | Source::NoRemote => "n/a".into(),
    }
}

/// `PRs <n> | Issues <n>`, with the reason in brackets when one of them is not a number.
fn github_cell(s: &RepoStatus, note_code: Option<&str>) -> String {
    let c = status::counts_of(s);
    let mut cell = format!("PRs {} | Issues {}", number(c.prs), number(c.issues));
    // only a red head needs action; the other classes are in the JSON (`ci_main`) and in `status` without a PATH
    if s.ci_main.as_ref().is_some_and(|m| m.class == "red") {
        cell += " | main red";
    }
    let reason = match (c.prs, c.issues) {
        (Source::Failed, _) => s.pr_error.as_deref().map(classify),
        (_, Source::Failed) => s.issue_error.as_deref().map(classify),
        (Source::NoRemote, _) => Some("no-github-origin"),
        (Source::NotRead, _) | (_, Source::NotRead) => Some(note_code.unwrap_or("not-read")),
        _ => None,
    };
    if let Some(r) = reason {
        cell += &format!(" ({r})");
    }
    cell
}

fn sync_cell(s: &RepoStatus) -> String {
    let f = &s.facts;
    if s.head_unreadable() {
        "(ref unreadable)".into()
    } else if f.upstream.gone {
        "upstream gone".into()
    } else if f.head.is_none() {
        "(unborn)".into()
    } else if f.branch.is_none() {
        "-".into()
    } else if let Some(u) = &f.upstream.short {
        format!(
            "{} +{}/-{}",
            status::escape_for_text(u),
            f.ahead.unwrap_or(0),
            f.behind.unwrap_or(0)
        )
    } else {
        "no upstream".into()
    }
}

fn dirty_cell(s: &RepoStatus) -> String {
    if s.head_unreadable() {
        return "do not commit".into();
    }
    if s.changes_unknown {
        return "unknown".into();
    }
    let c = &s.changes;
    let parts: Vec<String> = [
        (c.conflicts, "conflicts"),
        (c.staged, "staged"),
        (c.unstaged, "unstaged"),
        (c.untracked, "untracked"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, w)| format!("{n} {w}"))
    .collect();
    if parts.is_empty() {
        "clean".into()
    } else {
        parts.join(" ")
    }
}

/// A total is a number only when every repository with a GitHub origin gave one (the JSON `totals` has the state).
fn total_cell(s: Source) -> String {
    match s {
        Source::Read { .. } => number(s),
        _ => "n/a".into(),
    }
}

/// The text of `status PATH..`; `paths` are the arguments as given, `scan` is set when a directory was scanned and
/// `note_code` is the code of the GitHub note of the run (`offline`, `no-token`).
pub fn render(
    paths: &[String],
    list: &[RepoStatus],
    notices: &[Notice],
    scan: Option<&ScanOpts>,
    note_code: Option<&str>,
) -> String {
    let paths: Vec<String> = paths.iter().map(|p| status::escape_for_text(p)).collect();
    let mut out = format!(
        "status  paths={}  repositories={}",
        paths.join(","),
        list.len()
    );
    if let Some(o) = scan {
        out += &format!("  depth<={}", o.depth);
    }
    out += "\n\n";
    out += &format!("Repositories ({})\n", list.len());
    let mut attention = 0;
    let (mut ahead, mut behind) = (0, 0);
    let mut predictions_left = status::MAX_PREDICTIONS;
    for s in list {
        let mark = if status::reasons(s).is_empty() {
            ' '
        } else {
            attention += 1;
            '!'
        };
        let name = status::escape_for_text(s.label());
        if let Some(e) = &s.error {
            out += &format!("{mark} {name:<28} ({})\n", status::escape_for_text(e));
            // the unreadable ref is why the repository could not be read
            for broken in &s.broken_refs {
                out += &format!("    {}\n", broken.text());
            }
            continue;
        }
        ahead += s.facts.ahead.unwrap_or(0);
        behind += s.facts.behind.unwrap_or(0);
        let branch = match &s.facts.branch {
            Some(b) => status::escape_for_text(b),
            None => format!(
                "({})",
                s.facts
                    .head
                    .map(|h| crate::output::short(&h.to_string()).to_string())
                    .unwrap_or_default()
            ),
        };
        let chain = s
            .stack
            .as_ref()
            .and_then(|k| k.chain.as_ref())
            .map(|c| {
                c.iter()
                    .map(|b| status::escape_for_text(b))
                    .collect::<Vec<_>>()
                    .join("<-")
            })
            .unwrap_or_else(|| "-".into());
        out += &format!(
            "{mark} {name:<28} {branch}  {}  {} stack {chain}  {}\n",
            sync_cell(s),
            dirty_cell(s),
            github_cell(s, note_code)
        );
        for broken in &s.broken_refs {
            out += &format!("    {}\n", broken.text());
        }
        if s.open_changes["count"] != 0
            || s.open_changes["landed_unpushed"]
                .as_u64()
                .is_some_and(|count| count > 0)
        {
            status::render_open_changes(&mut out, &s.open_changes);
        }
        status::render_worktrees(&mut out, &s.worktrees_report);
        status::render_hotspots(&mut out, &s.hotspots, &mut predictions_left);
    }
    let t = status::totals(list);
    out += &format!(
        "\nTotals  PRs {} | Issues {} | ahead {ahead} | behind {behind}\n",
        total_cell(t.prs),
        total_cell(t.issues)
    );
    if !notices.is_empty() {
        out += &format!("\nNotices ({})\n", notices.len());
        for n in notices {
            out += &format!("  {}\n", n.message);
        }
    }
    out += &format!(
        "\n{attention} of {} repositories need attention\n",
        list.len()
    );
    out
}
