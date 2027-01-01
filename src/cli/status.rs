//! CLI arguments, help and handlers for status.
use super::*;
#[path = "status_local.rs"]
pub(super) mod local;

#[derive(Args)]
pub(super) struct StatusArgs {
    #[command(flatten)]
    pub(super) common: Common,
    /// Show changed files and Tasks locally (the default in a Task worktree or a standalone registered repository)
    #[arg(long, conflicts_with_all = ["paths","fetch","worktrees","review","stats","verbose","rules_path","icons","root","repos","depth","limit"])]
    files: bool,
    /// agent-rules checkout [default: <workspace>/.agents]
    #[arg(long, value_name = "PATH")]
    pub(super) rules_path: Option<PathBuf>,
    /// Detailed text: a card of facts per repository and the full explanation of every reason it needs action (the JSON
    /// is the same). With --files, list finished Tasks individually
    #[arg(short = 'l', long)]
    pub(super) long: bool,
    /// Overall deadline of the run, 1s to 10m, like 90s or 2m (not with --offline)
    #[arg(long, value_name = "DURATION", default_value = "90s", value_parser = parse_timeout, conflicts_with = "offline")]
    pub(super) timeout: Duration,
    /// Print diagnostics at the end: API requests, rate limit, elapsed time (not with --offline); with --json the
    /// document gets a `stats` member
    #[arg(long, conflicts_with = "offline")]
    pub(super) stats: bool,
    /// Print the diagnostics per repository and source, then the stats line (not with --offline); with --json they go
    /// to stderr
    #[arg(long, conflicts_with = "offline")]
    pub(super) verbose: bool,
    /// Fetch origin of every repository first: remote-tracking refs only, no prune, no tags, no submodules; the one
    /// thing that is not read-only
    #[arg(long)]
    pub(super) fetch: bool,
    /// List the linked worktrees of each repository (the main checkout is not listed)
    #[arg(long)]
    pub(super) worktrees: bool,
    /// Also read review state from conversation comments and submitted reviews (two bounded lists per pull
    /// request, at most 200 per run; not with --offline)
    #[arg(long, conflicts_with = "offline")]
    pub(super) review: bool,
    /// Glyph set of the text: unicode, nerd or ascii [default: unicode on a terminal with a UTF-8 locale, else ascii]
    #[arg(long, value_name = "SET", value_parser = ["unicode", "nerd", "ascii"])]
    pub(super) icons: Option<String>,
    /// Only these repositories, in one line each with the stack of the current branch and the GitHub counts; with
    /// --json the same document plus `kind`, `depth` and `stack` per repository. A PATH that is a repository (a checkout
    /// or a linked worktree) shows it with its nested submodules; any other directory is scanned below for repositories.
    /// The JSON key of a repository is its path relative to the workspace root. Text uses the current directory. Not with --long, --icons, --worktrees,
    /// --review, --stats, --verbose, --repo. Without a PATH: the repositories of the workspace
    #[arg(value_name = "PATH", conflicts_with_all = ["long", "icons", "worktrees", "review", "stats", "verbose"])]
    pub(super) paths: Vec<PathBuf>,
    /// Only when a PATH is a directory that is scanned: how many levels below it repositories and their submodules are
    /// listed, 0 to 64 [default: 16]; a cut is a notice
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(0..=status_all::MAX_DEPTH as i64))]
    pub(super) depth: Option<u32>,
    /// Only when a PATH is a directory that is scanned: the most repositories of a run, 1 to 1024 [default: 256]; more is
    /// a usage error (exit 2)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=status_all::MAX_LIMIT as i64))]
    pub(super) limit: Option<u32>,
}

/// The bounds of `--timeout`, the overall deadline of the run.
pub const MIN_TIMEOUT: Duration = Duration::from_secs(1);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(600);

/// A duration as Go writes it (`90s`, `2m`, `1m30s`, `1.5s`, `500ms`; units ns, us, ms, s, m, h) within 1s to 10m.
pub fn parse_timeout(text: &str) -> std::result::Result<Duration, String> {
    let bad = |why: &str| format!("{text:?} is not a duration: {why} (like 90s, 2m or 1m30s)");
    let mut rest = text.strip_prefix('+').unwrap_or(text);
    if rest.is_empty() {
        return Err(bad("empty"));
    }
    let mut total_ns: u64 = 0;
    while !rest.is_empty() {
        let n_end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let (num, tail) = rest.split_at(n_end);
        let (whole, fraction) = num.split_once('.').unwrap_or((num, ""));
        if (whole.is_empty() && fraction.is_empty()) || fraction.contains('.') {
            return Err(bad("a number is missing"));
        }
        let whole: u64 = if whole.is_empty() {
            0
        } else {
            whole.parse().map_err(|_| bad("invalid number"))?
        };
        let u_end = tail
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(tail.len());
        let (unit, next) = tail.split_at(u_end);
        let ns = match unit {
            "ns" => 1,
            "us" | "\u{b5}s" | "\u{3bc}s" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            "" => return Err(bad("the unit is missing")),
            _ => return Err(bad("unknown unit")),
        };
        // Multiplication by the unit, working from the final decimal digit
        // to the first, gives the fractional nanoseconds without rounding.
        let fractional_ns = fraction.bytes().rev().fold(0, |carry, digit| {
            (u64::from(digit - b'0') * ns + carry) / 10
        });
        total_ns = whole
            .checked_mul(ns)
            .and_then(|n| n.checked_add(fractional_ns))
            .and_then(|n| n.checked_add(total_ns))
            .ok_or_else(|| bad("duration overflow"))?;
        rest = next;
    }
    let d = Duration::from_nanos(total_ns);
    if !(MIN_TIMEOUT..=MAX_TIMEOUT).contains(&d) {
        return Err(format!(
            "{text} is outside {}s to {}m",
            MIN_TIMEOUT.as_secs(),
            MAX_TIMEOUT.as_secs() / 60
        ));
    }
    Ok(d)
}

pub(super) fn same_path(a: &str, b: &std::path::Path) -> bool {
    let (a, b) = (std::path::Path::new(a), b);
    a == b
        || matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// The workspace of `status PATH..`: the repositories of the paths. The root (the rules checkout, the JSON `root`) is
/// `--root`, else the one `workspace` finds, else the current directory; no workspace is needed.
pub(super) fn path_workspace(
    c: &Common,
    rules_path: Option<&Path>,
    a: &StatusArgs,
) -> Result<(Workspace, status_all::Resolved)> {
    if !c.repos.is_empty() {
        return Err(Error::usage("--repo does not apply with a PATH"));
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = c
        .root
        .clone()
        .or_else(|| repo::default_root(&cwd))
        .unwrap_or_else(|| cwd.clone());
    if !root.is_dir() {
        return Err(Error::usage(format!(
            "workspace root is not a directory: {}",
            root.display()
        )));
    }
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    let rules = sync::rules::checkout_path(&root, rules_path);
    let mut resolved = status_all::resolve(
        &a.paths,
        &cwd,
        a.depth.map(|d| d as usize),
        a.limit.map(|l| l as usize),
        &rules,
    )?;
    // A JSON reader joins rows by repository key. The first path chooses
    // the checkout to inspect when several linked checkouts are named.
    if c.json {
        let mut keys = std::collections::BTreeSet::new();
        resolved
            .targets
            .retain(|target| keys.insert(status::checkout_key(&target.repo.path)));
    }
    let ws = Workspace {
        root: root.to_string_lossy().into_owned(),
        repos: resolved.targets.iter().map(|t| t.repo.clone()).collect(),
        rejected: resolved.rejected.clone(),
        github: GithubState::discover(c.offline),
    };
    Ok((ws, resolved))
}

pub(super) fn run_status(a: StatusArgs) -> Result<u8> {
    let local = a.paths.is_empty()
        && a.common.root.is_none()
        && a.common.repos.is_empty()
        && !a.fetch
        && !a.worktrees
        && !a.long
        && !a.review
        && !a.stats
        && !a.verbose
        && a.rules_path.is_none()
        && a.icons.is_none()
        && a.depth.is_none()
        && a.limit.is_none();
    if a.files || (local && local::applies()) {
        return files_cmd::report_failure(
            "status",
            a.common.json,
            files_cmd::status(a.common.json, a.long),
            Default::default(),
        );
    }
    let json = a.common.json;
    match execute(a) {
        Err(err) if json => {
            let usage = err.kind() == Kind::Usage;
            let response = stw_model::Envelope::<stw_model::repository::Workspace> {
                schema_version: 5,
                command: "status".into(),
                outcome: if usage {
                    stw_model::Outcome::Refused
                } else {
                    stw_model::Outcome::Failed
                },
                data: None,
                writes: vec![],
                operation: None,
                next: vec![],
                notices: vec![],
                error: Some(stw_model::Error {
                    code: if usage { "usage" } else { "status-failed" }.into(),
                    message: err.to_string(),
                    repo: None,
                    next: vec![],
                }),
            };
            output::print_report(&response);
            Ok(if usage { exit::USAGE } else { exit::FAILED })
        }
        result => result,
    }
}

fn execute(a: StatusArgs) -> Result<u8> {
    let started = std::time::Instant::now();
    let mut c = a.common.clone();
    if c.json {
        let cwd = std::env::current_dir().unwrap_or_default();
        let top = c.root.clone().or_else(|| {
            repo::discover::discover(&cwd).and_then(|r| r.workdir().map(Path::to_path_buf))
        });
        if let Some(main) = top.as_deref().and_then(|path| {
            let checkout = repo::open(path).ok()?;
            let main = repo::worktrees::main_work_tree(&checkout)?;
            (!same_path(&path.to_string_lossy(), &main)).then_some(main)
        }) {
            c.root = Some(repo::topmost_superproject(&main));
        }
    }
    if a.paths.is_empty() && (a.depth.is_some() || a.limit.is_some()) {
        let flag = if a.depth.is_some() {
            "--depth"
        } else {
            "--limit"
        };
        return Err(Error::usage(format!(
            "{flag} applies only when a PATH is a directory that is scanned for repositories; no PATH is given"
        )));
    }
    let (ws, res) = if a.paths.is_empty() {
        (workspace(&c, a.rules_path.as_deref())?, None)
    } else {
        let (ws, res) = path_workspace(&c, a.rules_path.as_deref(), &a)?;
        (ws, Some(res))
    };
    let scan = res
        .as_ref()
        .and_then(|r| r.scan)
        .map(|(depth, limit)| status_all::ScanOpts {
            depth,
            limit,
            timeout_secs: a.timeout.as_secs(),
        });
    let root = PathBuf::from(&ws.root);
    // `--timeout` counts from the start of the run; the local reads never take more than 8 s of it.
    let end = started + a.timeout;
    let opts = status::StatusOpts {
        worktrees: a.worktrees,
        fetch: a.fetch,
        review: a.review,
        stack: res.is_some(),
        change_deadline: Some(
            end.min(std::time::Instant::now() + std::time::Duration::from_secs(8)),
        ),
    };
    let mut list = match &res {
        Some(r) => repo::par_map(&r.targets, repo::MAX_PARALLEL, |t| {
            status::collect_local(&t.repo, &t.top, &opts, ws.github.client())
        }),
        None => repo::for_each(&ws.repos, |r| {
            status::collect_local(r, &root, &opts, ws.github.client())
        }),
    };
    if let Some(r) = &res {
        for (s, t) in list.iter_mut().zip(&r.targets) {
            s.depth = t.depth;
            s.key = t.key.clone();
            s.path = t.key.clone();
        }
    }
    let local_done = started.elapsed();
    if let Some(cl) = ws.github.client() {
        cl.arm_deadline_until(end, a.timeout);
    }
    list = repo::for_each_mut(list, |s| status::read_remote(s, ws.github.client()));
    if let Some(cl) = ws.github.client() {
        let slugs: Vec<String> = list.iter().filter_map(|s| s.slug.clone()).collect();
        let listed = crate::issue_list::read(
            &slugs,
            crate::issue_list::PAGE,
            crate::issue_list::BATCH,
            |body| cl.graphql(body),
        );
        for s in &mut list {
            if let Some(slug) = &s.slug {
                if let Some(row) = listed.iter().find(|r| &r.name == slug) {
                    s.issue_list = Some(row.clone());
                }
            }
        }
    }
    if let (true, Some(cl)) = (a.review, ws.github.client()) {
        list = status_review::read_reviews(list, cl);
    }
    let timings = status_stats::Timings {
        total: started.elapsed(),
        local: local_done,
        remote: started.elapsed().saturating_sub(local_done),
    };
    let stats = ws.github.client().map(|cl| cl.stats()).unwrap_or_default();
    let diag = a.stats || a.verbose;
    let rules = sync::rules::agent_rules(
        &root,
        None,
        &sync::rules::RulesOpts {
            path: a.rules_path.clone(),
            ..Default::default()
        },
    );
    let mut notices =
        status::collect_notices(&ws.github, &rejected_status_notices(&ws.rejected), &list);
    if let Some(r) = &res {
        let depth = scan.map_or(status_all::DEFAULT_DEPTH, |o| o.depth);
        notices.extend(status_all::extra_notices(
            &list, &r.cut, &r.beyond, &r.empty, depth,
        ));
    }
    if c.json {
        let report = status::report(
            &ws.root,
            &ws.github,
            &list,
            &notices,
            &opts,
            diag.then(|| status_stats::to_json(&stats, &timings)),
            sync::rules::to_json(&rules),
            rejected_json(&ws.rejected),
            &a.paths,
            scan.as_ref(),
        )?;
        output::print_report(&report);
        if a.verbose {
            // standard output stays one JSON document
            eprintln!();
            eprint!(
                "{}",
                status_stats::breakdown(&stats, status::escape_for_text)
            );
            eprintln!("{}", status_stats::stats_line(&stats, &timings));
        }
    } else if res.is_some() {
        let paths: Vec<String> = a.paths.iter().map(|p| output::p2s(p)).collect();
        print!(
            "{}",
            status_all::render(
                &paths,
                &list,
                &notices,
                scan.as_ref(),
                ws.github.note_code()
            )
        );
    } else {
        let mut tail = String::new();
        if a.verbose {
            tail += "\n";
            tail += &status_stats::breakdown(&stats, status::escape_for_text);
        }
        if diag {
            tail += &status_stats::stats_line(&stats, &timings);
            tail.push('\n');
        }
        print!(
            "{}",
            status::render_human(
                &notices,
                &list,
                &sync::rules::render_human(&rules),
                &status::View {
                    icons: status::resolve_icons(a.icons.as_deref(), &status::Terminal::detect()),
                    long: a.long,
                    diagnostics: &tail,
                }
            )
        );
    }
    let failed = list
        .iter()
        .any(|s| s.error.is_some() || !s.changes.unreadable_submodules.is_empty());
    Ok(if failed { exit::FAILED } else { exit::OK })
}
