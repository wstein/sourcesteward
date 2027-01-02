//! CLI arguments, help and handlers for watch.
use super::*;

pub(super) const WATCH_HELP: &str =
    "Select --all or one or more categories when polling. --status reads saved state.
A --stream or --until-event run that ends says on stderr why, what a next run still sees and how to start it again.
A second Ctrl-C ends it at once.
With --all, discussions that are switched off and a wiki that cannot be read are named once on stderr, not errors.

Event kinds emitted by the watcher:
  --branch NAME / --all-branches: branch-head-changed
  --prs: new-pr, head-changed, ready-state-changed, base-changed, merged, closed
  PR checks: checks-green, checks-red, checks-pending-timeout
  Mergeability: mergeable-changed, restack-needed
  Health: watch-error, watch-recovered
  --workflows: workflow-completed
  --issues: issue-changed
  --reviews: review-state-changed, review-comment-added
  --discussions: discussion-changed
  --wiki: wiki-changed

With .stw/watch.toml, start configured repositories with stw watch --stream --all.

stw watch --changes watches the local Changes instead of GitHub (no network, no gh, read-only):
  Changes: change-started, new-patch-set, topic-changed, work-item-changed, labels-changed, postponed-changed, landed, abandoned, reopened, phase-changed
  Reviews: review-requested, vote-posted, finding-opened, finding-resolved, carried
  Claims: claim-taken, claim-released, claim-stale
  Messages: message-posted (stw message; data, never an approval; only the rules of the reader's owner
            decide whether it may assign work)
  Other: snapshot (the first run), unreadable (a review chain that cannot be followed)
  --for AGENT shows what needs that agent; --change ID, --topic NAME and --wi ID select Changes.
  --until-event takes these kinds, KIND:ID, clear:ID, findings:ID and phase:ID=PHASE (a state that already holds counts).
  Interval: --interval DURATION from 1s [default: 2s].

stw watch --tasks reads the first-parent history of the local State.
  task-created, task-started, task-finished, task-saved, task-landed, task-holder-changed, task-reopened, task-abandoned,
  message-posted.
  Use --until-event KIND or KIND:ID to wait. The first run prints a task-snapshot.

See https://github.com/wstein/sourcesteward/blob/main/docs/review-and-watch.md";

#[derive(Args)]
pub(super) struct WatchArgs {
    /// Watch the local Changes: new patch sets, reviews, votes, findings, phase, topic, work item, labels, claims and landing. No network and no gh.
    #[arg(long, conflicts_with_all = ["all", "status", "prs", "workflows", "issues", "reviews", "discussions", "wiki", "branch", "all_branches", "repo", "workspace", "config", "ignore_author", "ignore_label", "max_open_prs", "detail_every"])]
    pub(super) changes: bool,
    /// Watch local Task events in the State history. No network and no gh.
    #[arg(long, conflicts_with_all = ["changes", "all", "status", "prs", "workflows", "issues", "reviews", "discussions", "wiki", "branch", "all_branches", "repo", "config", "ignore_author", "ignore_label", "max_open_prs", "detail_every"])]
    pub(super) tasks: bool,
    /// With --tasks: select a full Task ID. Repeatable.
    #[arg(long, value_name = "ID", requires = "tasks")]
    pub(super) task: Vec<String>,
    /// Print JSON Lines explicitly (the default).
    #[arg(long, conflicts_with_all = ["human", "template", "template_string"])]
    pub(super) json: bool,
    /// With --changes: only what needs the attention of this agent (the kinds of `stw review inbox`; `human` for decisions).
    /// With --tasks: messages for this agent and events of Tasks it holds or finished.
    #[arg(long = "for", value_name = "AGENT")]
    pub(super) for_agent: Option<String>,
    /// With --changes: only this Change (id or prefix). Repeatable.
    #[arg(long = "change", value_name = "ID", requires = "changes")]
    pub(super) change: Vec<String>,
    /// With --changes: only Changes of this topic (the filter of `stw change --topic`).
    #[arg(long, value_name = "NAME", requires = "changes")]
    pub(super) topic: Option<String>,
    /// With --changes: only Changes of this work item (the filter of `stw change --wi`).
    #[arg(long, value_name = "ID", requires = "changes")]
    pub(super) wi: Option<String>,
    /// Watch all event categories, including each repository’s default branch.
    #[arg(long, conflicts_with_all = ["status", "prs", "workflows", "issues", "reviews", "discussions", "wiki"])]
    pub(super) all: bool,
    /// Watch a named branch in each repository. Repeat to select more branches.
    #[arg(long, value_name = "NAME", conflicts_with = "status")]
    pub(super) branch: Vec<String>,
    /// Watch every branch in each repository.
    #[arg(long, conflicts_with = "status")]
    pub(super) all_branches: bool,
    /// Watch pull requests, their checks, mergeability and restack events.
    #[arg(long, conflicts_with = "status")]
    pub(super) prs: bool,
    /// Watch GitHub wiki Git head updates.
    #[arg(long, conflicts_with = "status")]
    pub(super) wiki: bool,
    /// Watch submitted PR reviews and inline review comments.
    #[arg(long, conflicts_with = "status")]
    pub(super) reviews: bool,
    /// Watch new and updated GitHub discussions.
    #[arg(long, conflicts_with = "status")]
    pub(super) discussions: bool,
    /// Emit workflow-completed for failed Actions runs outside open PR head checks.
    #[arg(long, conflicts_with = "status")]
    pub(super) workflows: bool,
    /// Watch open issues and emit issue-changed for opens, updates and closures.
    #[arg(long, conflicts_with = "status")]
    pub(super) issues: bool,
    /// Print polling diagnostics to stderr. Repeat for repository and PR decisions.
    #[arg(short = 'v', long, action = clap::ArgAction::Count, conflicts_with = "status")]
    pub(super) verbose: u8,
    /// OWNER/NAME or a GitHub HTTPS repository URL, repeatable. Defaults to .stw/watch.toml if present, otherwise the current repository’s GitHub origin.
    #[arg(long = "repo")]
    pub(super) repo: Vec<String>,
    /// Watch all GitHub repositories in the workspace, or the current standalone Git repository.
    /// With --tasks: follow the root and checked-out submodules locally.
    #[arg(long)]
    pub(super) workspace: bool,
    /// Read this watch.toml instead of `.stw/watch.toml`.
    #[arg(long, value_name = "PATH")]
    pub(super) config: Option<std::path::PathBuf>,
    /// Do not report pull requests by this author. Repeatable. Overrides watch.toml when set.
    #[arg(long = "ignore-author")]
    pub(super) ignore_author: Vec<String>,
    /// Do not report pull requests with this label. Repeatable. Overrides watch.toml when set.
    #[arg(long = "ignore-label")]
    pub(super) ignore_label: Vec<String>,
    /// Most open pull requests read per repository, 1 to 2000. [default: 2000]
    #[arg(long = "max-open-prs")]
    pub(super) max_open_prs: Option<u32>,
    /// Cycles between refreshes of pull request detail. [default: 10]
    #[arg(long = "detail-every")]
    pub(super) detail_every: Option<u64>,
    /// Poll once, record transitions, and exit. The open list is not changed on a failed read.
    #[arg(long, conflicts_with_all = ["status", "stream", "until_event"])]
    pub(super) once: bool,
    /// Poll until SIGINT, SIGTERM, or --max-idle.
    #[arg(long, conflicts_with_all = ["status", "until_event"])]
    pub(super) stream: bool,
    /// Poll until one of these event kinds is printed, or --timeout. Comma-separated or repeatable.
    #[arg(long = "until-event", value_delimiter = ',')]
    pub(super) until_event: Vec<String>,
    /// Polling interval, at least 10s. Only with --stream. [default: 60s]
    #[arg(long, value_name = "DURATION")]
    pub(super) interval: Option<String>,
    /// With --stream, exit 0 after this long without an event. 0 is off. [default: 0]
    #[arg(long, value_name = "DURATION")]
    pub(super) max_idle: Option<String>,
    /// With --until-event, exit 4 after this long without a matching event. [default: 590s]
    #[arg(long, value_name = "DURATION")]
    pub(super) timeout: Option<String>,
    /// Print one human-readable line per event instead of JSON Lines.
    #[arg(long, conflicts_with = "status")]
    pub(super) human: bool,
    /// TOML file with event-specific [templates] overrides
    #[arg(long, value_name = "PATH", conflicts_with_all = ["human", "status"])]
    pub(super) template: Option<PathBuf>,
    /// Override an event template inline. Repeatable as KIND=TEXT.
    #[arg(long, value_name = "KIND=TEXT", conflicts_with_all = ["human", "status"])]
    pub(super) template_string: Vec<String>,
    /// Read the heartbeat and the accepted state. No network and no lock.
    #[arg(long)]
    pub(super) status: bool,
    /// Force the next successful read to be a silent baseline, and repair a corrupt state.
    #[arg(long)]
    pub(super) baseline: bool,
    /// Absolute state directory. The default is under the XDG state home and is not a Go watch directory.
    #[arg(long)]
    pub(super) state_dir: Option<std::path::PathBuf>,
}

pub(super) fn workspace_slugs() -> Result<Vec<String>> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = crate::repo::default_root(&cwd)
        .or_else(|| crate::repo::top_level(&cwd))
        .ok_or_else(|| {
            Error::usage("no workspace root: run inside the workspace or set STW_ROOT")
        })?;
    let repos = crate::repo::list_repos_checked(&root)?;
    let mut slugs = Vec::new();
    for repo in repos {
        let git = crate::repo::open_isolated(&repo.path)?;
        if let Some(slug) = crate::repo::slug(&git) {
            slugs.push(slug);
        }
    }
    if slugs.is_empty() {
        return Err(Error::usage(
            "the workspace has no GitHub repository to watch",
        ));
    }
    Ok(slugs)
}

pub(super) fn load_watch_file(
    a: &WatchArgs,
) -> Result<Option<crate::watch::watch_toml::WatchFile>> {
    let path = if let Some(path) = &a.config {
        path.clone()
    } else if !a.repo.is_empty() || a.workspace {
        return Ok(None);
    } else {
        let mut dir = std::env::current_dir().unwrap_or_default();
        loop {
            let candidate = dir.join(".stw").join("watch.toml");
            if candidate.is_file() {
                let meta = std::fs::symlink_metadata(&candidate).map_err(|e| {
                    Error::usage(format!("cannot read {}: {e}", candidate.display()))
                })?;
                if meta.file_type().is_symlink() {
                    return Err(Error::usage(format!(
                        "{} is a symlink",
                        candidate.display()
                    )));
                }
                break candidate;
            }
            if !dir.pop() {
                return Ok(None);
            }
        }
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|e| Error::usage(format!("cannot read {}: {e}", path.display())))?;
    crate::watch::watch_toml::parse_watch_toml(&text)
        .map(Some)
        .map_err(Error::usage)
}

pub(super) fn watch_repo_arg(value: &str) -> Result<String> {
    let slug = if let Some(path) = value.strip_prefix("https://github.com/") {
        let path = path.strip_suffix('/').unwrap_or(path);
        path.strip_suffix(".git").unwrap_or(path)
    } else {
        value
    };
    if crate::watch_reader::http::valid_repo(slug) {
        Ok(slug.to_owned())
    } else {
        Err(Error::usage(
            "watch --repo must be OWNER/NAME or https://github.com/OWNER/NAME",
        ))
    }
}

/// After a stream that ended without an error, say on stderr why, and how to go on. At a terminal the line starts
/// behind the `^C` of the shell.
pub(super) fn say_why_stopped<W: std::io::Write>(
    output: &crate::watch::command::Lines<'_, W>,
    started: std::time::Instant,
    missed: &str,
) {
    use crate::watch::stop::{self, Stop};
    use std::io::IsTerminal;
    let (events, Some(why)) = output.end() else {
        return;
    };
    let mut err = std::io::stderr();
    if why == Stop::Signal && err.is_terminal() {
        let _ = std::io::Write::write_all(&mut err, b"\n");
    }
    let restart = stop::restart_command(std::env::args_os());
    stop::report(&mut err, why, started.elapsed(), events, missed, &restart);
}

pub(super) fn run_watch(a: WatchArgs) -> Result<u8> {
    let command = if a.status { "watch status" } else { "watch" };
    let json = a.json || (!a.human && a.template.is_none() && a.template_string.is_empty());
    history_result(command, json, run_watch_inner(a, json))
}

fn run_watch_inner(a: WatchArgs, json: bool) -> Result<u8> {
    use crate::watch::command::{self, StreamLimits};
    use crate::watch::event::Kind;
    use crate::watch_reader::host::HostObserver;
    use crate::watch_reader::http::WatchHttp;
    if a.changes || a.tasks {
        return super::watch_changes::run(a, json);
    }
    if a.for_agent.is_some() {
        return Err(Error::usage("--for requires --changes or --tasks"));
    }
    let until = !a.until_event.is_empty();
    let modes = [a.once, a.stream, until, a.status]
        .into_iter()
        .filter(|on| *on)
        .count();
    if modes != 1 {
        return Err(Error::usage(
            "pass exactly one of --once, --stream, --until-event and --status",
        ));
    }
    if !a.status
        && ![
            a.all,
            a.prs,
            a.workflows,
            a.issues,
            a.reviews,
            a.discussions,
            a.wiki,
            a.all_branches,
            !a.branch.is_empty(),
        ]
        .into_iter()
        .any(|selected| selected)
    {
        return Err(Error::usage(
            "stw watch: select --all or at least one category: --prs, --workflows, --issues, --reviews, --discussions, --wiki, --branch NAME, --all-branches",
        ));
    }
    for name in &a.branch {
        if crate::watch_reader::http::encode_branch_segment(name).is_none() {
            return Err(Error::usage(format!("invalid --branch name {name:?}")));
        }
    }
    if a.status && a.baseline {
        return Err(Error::usage("--baseline is not valid with --status"));
    }
    if a.interval.is_some() && !(a.stream || until) {
        return Err(Error::usage(
            "--interval is only valid with --stream or --until-event",
        ));
    }
    if a.max_idle.is_some() && !a.stream {
        return Err(Error::usage("--max-idle is only valid with --stream"));
    }
    if a.timeout.is_some() && !until {
        return Err(Error::usage("--timeout is only valid with --until-event"));
    }
    for kind in &a.until_event {
        if !Kind::parse(kind).is_some_and(|kind| Kind::ALL.contains(&kind)) {
            return Err(Error::usage(format!(
                "--until-event: {kind:?} is not an event kind"
            )));
        }
    }
    if a.status {
        if let Some(dir) = a.state_dir.as_ref().filter(|dir| dir.is_absolute()) {
            let now = crate::tidy::now_secs();
            return match command::run_status(dir, now, &mut std::io::stdout()) {
                Ok(code) => Ok(code),
                Err(err) => Ok(crate::watch::output::refused(
                    "watch status",
                    err,
                    json,
                    false,
                )),
            };
        }
    }
    let file = load_watch_file(&a)?;
    let repos = if !a.repo.is_empty() {
        a.repo
            .iter()
            .map(|repo| watch_repo_arg(repo))
            .collect::<Result<Vec<_>>>()?
    } else if a.workspace {
        workspace_slugs()?
    } else if let Some(file) = &file {
        if file.repos.is_empty() {
            return Err(Error::usage("watch.toml names no repository"));
        }
        file.repos.clone()
    } else {
        let cwd = std::env::current_dir()?;
        let repo = crate::repo::discover::discover(&cwd)
            .ok_or_else(|| Error::usage("no current Git repository; use --repo OWNER/NAME"))?;
        let root = repo.workdir().unwrap_or_else(|| repo.git_dir());
        let isolated = crate::repo::open_isolated(root)?;
        let slug = crate::repo::slug(&isolated).ok_or_else(|| {
            Error::usage("the current repository has no GitHub origin; use --repo OWNER/NAME")
        })?;
        vec![watch_repo_arg(&slug)?]
    };
    let interval = match a.interval.as_deref() {
        Some(text) => command::parse_duration_secs(text)
            .map_err(Error::usage)
            .and_then(|secs| {
                if secs < command::MIN_INTERVAL_SECS {
                    Err(Error::usage(format!(
                        "--interval {text} is below the minimum of {}s",
                        command::MIN_INTERVAL_SECS
                    )))
                } else {
                    Ok(secs)
                }
            })?,
        None => file
            .as_ref()
            .and_then(|f| f.interval_secs)
            .unwrap_or(command::DEFAULT_INTERVAL_SECS),
    };
    let max_open = match a.max_open_prs {
        Some(n) if (1..=2000).contains(&n) => u64::from(n),
        Some(_) => return Err(Error::usage("--max-open-prs must be from 1 to 2000")),
        None => file.as_ref().and_then(|f| f.max_open_prs).unwrap_or(0),
    };
    let detail_every = match a.detail_every {
        Some(0) => return Err(Error::usage("--detail-every must be at least 1")),
        Some(n) => n,
        None => file.as_ref().and_then(|f| f.detail_every).unwrap_or(10),
    };
    let ignore_authors = if a.ignore_author.is_empty() {
        file.as_ref()
            .map(|f| f.ignore_authors.clone())
            .unwrap_or_default()
    } else {
        a.ignore_author.clone()
    };
    let ignore_labels = if a.ignore_label.is_empty() {
        file.as_ref()
            .map(|f| f.ignore_labels.clone())
            .unwrap_or_default()
    } else {
        a.ignore_label.clone()
    };
    let dir = match &a.state_dir {
        Some(dir) if dir.is_absolute() => dir.clone(),
        Some(_) => return Err(Error::usage("the state directory must be an absolute path")),
        None => command::state_dir_for_repos(&repos),
    };
    let sources = if a.status || a.human {
        Default::default()
    } else {
        crate::watch::templates::merge(
            file.map(|f| f.templates).unwrap_or_default(),
            a.template.as_deref(),
            &a.template_string,
        )
        .map_err(Error::usage)?
    };
    let templates = if sources.is_empty() {
        None
    } else {
        let templates =
            crate::watch::templates::Templates::compile(&sources).map_err(Error::usage)?;
        for kind in &a.until_event {
            if !Kind::parse(kind).is_some_and(|kind| templates.contains(kind)) {
                return Err(Error::usage(format!(
                    "--until-event {kind:?} requires a template for that event"
                )));
            }
        }
        Some(templates)
    };
    let now = crate::tidy::now_secs();
    let mut watch_started = false;
    let code = if a.status {
        command::run_status(&dir, now, &mut std::io::stdout())
    } else {
        if a.verbose > 0 {
            let categories = [
                (a.all || a.prs, "prs"),
                (a.all || a.workflows, "workflows"),
                (a.all || a.issues, "issues"),
                (a.all || a.reviews, "reviews"),
                (a.all || a.discussions, "discussions"),
                (a.all || a.wiki, "wiki"),
                (a.all || a.all_branches || !a.branch.is_empty(), "branches"),
            ]
            .into_iter()
            .filter_map(|(enabled, name)| enabled.then_some(name))
            .collect::<Vec<_>>();
            eprintln!("stw watch: categories={}", categories.join(","));
        }
        let (token, token_source) = crate::auth::find_token(&crate::auth::AuthEnv::from_process())
            .ok_or_else(|| Error::usage("no GitHub token for stw watch"))?;
        let issues = a.all || a.issues;
        let reviews = a.all || a.reviews;
        let discussions = a.all || a.discussions;
        let graph_client = (a.all || a.prs || issues || reviews || discussions).then(|| {
            crate::github::Client::with_base(
                token.clone(),
                token_source,
                "https://api.github.com".into(),
            )
        });
        let http = WatchHttp::new(
            token,
            "https://api.github.com".to_string(),
            "api.github.com".to_string(),
        );
        let mut source = HostObserver::new(
            http,
            Box::new(crate::tidy::now_secs),
            usize::try_from(max_open).unwrap_or(0),
            ignore_authors,
            ignore_labels,
        );
        source = source
            .with_prs(a.all || a.prs)
            .with_workflows(a.all || a.workflows)
            .with_wiki(a.all || a.wiki)
            .with_unavailable_as_notice(a.all && !a.discussions, a.all && !a.wiki)
            .with_branches(a.all, a.all_branches, a.branch);
        if let Some(client) = graph_client {
            source = source.with_graph_sources(client, issues, reviews, discussions);
        }
        let mut output = command::Lines::new(std::io::stdout(), a.human)
            .with_diagnostics(a.verbose, std::io::stderr());
        if let Some(templates) = templates {
            output = output.with_templates(templates);
        }
        let result = if a.stream || until {
            let max_idle = match a.max_idle.as_deref() {
                Some(text) => command::parse_duration_secs(text).map_err(Error::usage)?,
                None => 0,
            };
            let timeout_secs = if until {
                match a.timeout.as_deref() {
                    Some(text) => {
                        let secs = command::parse_duration_secs(text).map_err(Error::usage)?;
                        if secs == 0 {
                            return Err(Error::usage("--timeout must be a duration above 0"));
                        }
                        secs
                    }
                    None => 590,
                }
            } else {
                0
            };
            let mut pace = command::LivePace::install()
                .map_err(|err| Error::new(crate::error::Kind::Repository, err.to_string()))?;
            let started = std::time::Instant::now();
            let result = command::run_stream_output(
                &dir,
                &repos,
                &mut source,
                &mut output,
                StreamLimits {
                    baseline: a.baseline,
                    api_base: "https://api.github.com".to_string(),
                    interval_secs: interval,
                    max_idle_secs: max_idle,
                    detail_every,
                    until: a.until_event.clone(),
                    timeout_secs,
                },
                &mut pace,
            );
            if result.is_ok() {
                say_why_stopped(&output, started, crate::watch::stop::MISSED_GITHUB);
            }
            result
        } else {
            command::run_once_output(
                &dir,
                &repos,
                a.baseline,
                now,
                detail_every,
                &mut source,
                &mut output,
            )
        };
        watch_started = output.has_started();
        result
    };
    match code {
        Ok(code) => Ok(code),
        Err(err) => Ok(crate::watch::output::refused(
            if a.status { "watch status" } else { "watch" },
            err,
            json,
            watch_started,
        )),
    }
}
