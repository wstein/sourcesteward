//! `stw clone <url> [dir]` (D-20261221-10): `git clone` with the usual options passed through, then the public data
//! records (`stw data fetch`), and `.worktrees/` in `info/exclude` of the clone. No Git configuration is written by stw itself.
use std::path::PathBuf;

use clap::Args;
use stw_model::setup::{Cloned, Clones};
use stw_model::{Envelope, Error, FilePath, Next, Outcome, Repo};

use super::report::{render_report, Report};
use super::{data, Ctx, Refusal, Result};
use crate::git_runner::{self, CloneOption, CloneText, Op, RemoteName};

const HELP: &str = "\
Runs `git clone` (options below are passed through), then `stw data fetch`, so the records under refs/stw/data
arrive with the repository, and lists `.worktrees/` in .git/info/exclude of the clone. stw writes no Git configuration;
Git itself writes the remote and branch settings. With --depth or --shallow-*, the records may be incomplete (the warning says so).
A remote without records is no error. When the fetch of the records fails, the clone stays; run `stw data fetch`
in it later.";

#[derive(Args)]
#[command(after_help = HELP)]
pub(crate) struct CloneArgs {
    /// Where to clone from (a path, ssh, git or http(s) address)
    url: String,
    /// Directory to clone into [default: the name of the repository]
    dir: Option<String>,
    /// Cut the history to N commits (the data records may be incomplete)
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..))]
    depth: Option<u32>,
    /// Cut the history at this date (the data records may be incomplete)
    #[arg(long, value_name = "DATE")]
    shallow_since: Option<String>,
    /// Cut the history at this revision (repeatable; the data records may be incomplete)
    #[arg(long, value_name = "REV")]
    shallow_exclude: Vec<String>,
    /// Fetch only one branch
    #[arg(long, conflicts_with = "no_single_branch")]
    single_branch: bool,
    /// Fetch all branches even with --depth
    #[arg(long)]
    no_single_branch: bool,
    /// Check out this branch instead of the one HEAD names
    #[arg(short = 'b', long, value_name = "NAME")]
    branch: Option<String>,
    /// Name of the remote [default: origin]
    #[arg(short = 'o', long, value_name = "NAME")]
    origin: Option<String>,
    /// Partial clone: omit objects as the filter says (for example blob:none)
    #[arg(long, value_name = "SPEC")]
    filter: Option<String>,
    /// Fetch no tags
    #[arg(long)]
    no_tags: bool,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
    /// Run as if stw had been started in PATH
    #[arg(short = 'C', value_name = "PATH")]
    directory: Option<PathBuf>,
}

pub(crate) fn run(args: CloneArgs) -> u8 {
    let json = args.json;
    let mut cloned = None;
    let result = execute(args, &mut cloned);
    if !json {
        return render_report("clone", false, result);
    }
    // Git owns the checkout once clone succeeds, including when a later fetch fails.
    let mut doc = Envelope {
        schema_version: 5,
        command: "clone".into(),
        outcome: Outcome::Done,
        writes: vec![],
        operation: None,
        next: vec![],
        notices: vec![],
        error: None,
        data: cloned.map(|item| Clones { items: vec![item] }),
    };
    let status = match result {
        Ok(done) => {
            doc.writes = done.writes.into_iter().map(String::from).collect();
            crate::error::exit::OK
        }
        Err(r) => {
            let status = r.exit_code();
            doc.outcome = if doc.data.is_some() || r.failed {
                Outcome::Failed
            } else {
                Outcome::Refused
            };
            doc.writes = r.writes.into_iter().map(String::from).collect();
            doc.error = Some(Error {
                code: r.code.into(),
                message: r.message,
                next: vec![Next {
                    command: r.next,
                    why: if doc.data.is_some() {
                        "fetch the records in the existing clone"
                    } else {
                        "check the clone arguments"
                    }
                    .into(),
                }],
                repo: doc.data.as_ref().map(|d| d.items[0].repo.clone()),
            });
            status
        }
    };
    crate::output::print_report(&doc);
    status
}

fn text(value: &str, what: &str) -> Result<CloneText> {
    CloneText::parse(value).ok_or_else(|| {
        Refusal::usage(
            "usage",
            // The value is not printed: it can be an address with parameters.
            format!("{what} is empty, starts with `-` or holds a control character"),
            "stw clone --help",
        )
    })
}

fn execute(args: CloneArgs, cloned: &mut Option<Cloned>) -> Result<Report> {
    if let Some(dir) = &args.directory {
        std::env::set_current_dir(dir).map_err(|e| {
            Refusal::usage(
                "usage",
                format!("-C {}: {e}", dir.display()),
                "stw clone --help",
            )
        })?;
    }
    let cwd = std::env::current_dir()?;
    let remote = args.origin.as_deref().unwrap_or("origin");
    let remote_name = RemoteName::parse(remote).ok_or_else(|| {
        Refusal::usage(
            "bad-remote",
            // The value is not printed: it can be an address with parameters.
            "the value given is no remote name",
            "stw clone --help",
        )
    })?;
    let mut options = Vec::new();
    let mut warnings = Vec::new();
    if let Some(n) = args.depth {
        options.push(CloneOption::Depth(n));
    }
    if let Some(v) = &args.shallow_since {
        options.push(CloneOption::ShallowSince(text(v, "--shallow-since")?));
    }
    for v in &args.shallow_exclude {
        options.push(CloneOption::ShallowExclude(text(v, "--shallow-exclude")?));
    }
    if args.depth.is_some() || args.shallow_since.is_some() || !args.shallow_exclude.is_empty() {
        let option = if args.depth.is_some() {
            "--depth"
        } else if args.shallow_since.is_some() {
            "--shallow-since"
        } else {
            "--shallow-exclude"
        };
        warnings.push(format!(
            "{option} cuts the history: the data records under refs/stw/data may be incomplete"
        ));
    }
    if args.single_branch {
        options.push(CloneOption::SingleBranch(true));
    }
    if args.no_single_branch {
        options.push(CloneOption::SingleBranch(false));
    }
    if let Some(v) = &args.branch {
        options.push(CloneOption::Branch(text(v, "--branch")?));
    }
    if args.origin.is_some() {
        options.push(CloneOption::Origin(remote_name.clone()));
    }
    if let Some(v) = &args.filter {
        options.push(CloneOption::Filter(text(v, "--filter")?));
    }
    if args.no_tags {
        options.push(CloneOption::NoTags);
    }
    let url = text(&args.url, "the address")?;
    let mut dir = args
        .dir
        .as_deref()
        .map(|d| text(d, "the directory"))
        .transpose()?;
    let name = match &args.dir {
        Some(d) => d.clone(),
        None => match without_parameters(&args.url, &cwd) {
            Some(address) => {
                let name = default_dir(&address);
                dir = Some(text(&name, "the directory")?);
                name
            }
            None => default_dir(&args.url),
        },
    };
    let target = cwd.join(&name);

    git_runner::shared()
        .run(&cwd, Op::Clone { options, url, dir })
        .map_err(|error| {
            Refusal::new(
                "clone-failed",
                format!("git clone: {error}"),
                "stw clone --help",
            )
            .after_start()
        })?;
    let mut report = Report::new("done");
    report.writes = vec!["clone"];
    let item = cloned.insert(Cloned {
        repo: Repo(".".into()),
        dry_run: false,
        changes: vec![],
        dir: FilePath::new(&crate::repo::top_level(&cwd).unwrap_or(cwd), &target),
        remote: remote.to_owned(),
        updated: vec![],
        oversized: vec![],
        warnings,
    });
    let warnings = &item.warnings;
    let ctx = Ctx::open(&target).map_err(|r| after_clone(r.message, &name, warnings))?;
    let excluded = crate::tidy_apply::ensure_worktrees_excluded(&ctx.repo);
    if let Some(item) = excluded.as_ref().filter(|i| i.action == "failed") {
        return Err(after_clone(
            format!("writing .git/info/exclude failed: {}", item.reason),
            &name,
            warnings,
        ));
    }
    let fetched = data::fetch(&ctx, remote).map_err(|r| {
        after_clone(
            format!("fetch of the data records failed: {}", r.message),
            &name,
            warnings,
        )
    })?;
    // The folder is printed as it is on disk.
    report.text = format!(
        "Cloned {} into {}\n",
        git_runner::redact(&args.url, &[]),
        target.display()
    );
    for w in warnings {
        report.text.push_str(&format!("warning: {w}\n"));
    }
    if fetched.updated.is_empty() {
        if fetched.oversized.is_empty() {
            report.text.push_str("no stw data on the remote\n");
        }
    } else {
        report
            .text
            .push_str(&format!("From {remote}: {}\n", fetched.updated.join(", ")));
    }
    if let Some(note) = fetched.oversized_note() {
        report.text.push_str(&format!("{note}\n"));
    }
    item.updated = fetched.updated;
    item.oversized = fetched.oversized;
    Ok(report)
}

/// The refusal for a failure after the clone was made: the clone stays and `stw data fetch` catches up.
fn after_clone(message: String, name: &str, warnings: &[String]) -> Refusal {
    let mut text =
        format!("the repository was cloned into {name}, but {message}; run `stw data fetch` in it");
    for w in warnings {
        text.push_str(&format!(" (warning: {w})"));
    }
    let mut refusal = Refusal::new(
        "data-fetch-failed",
        text,
        format!("stw data fetch -C {}", super::absorb::quoted(name)),
    );
    refusal.writes = vec!["clone"];
    refusal
}

/// A URL or `host:path` address that has parameters or a fragment, without them; a local path keeps its name.
fn without_parameters(url: &str, cwd: &std::path::Path) -> Option<String> {
    let address = url.contains("://")
        || url
            .split_once(':')
            .is_some_and(|(host, _)| !host.contains('/') && !cwd.join(url).exists());
    if !address || !url.contains(['?', '#']) {
        return None;
    }
    // Redacted first: a password may hold `?` or `#`.
    let shown = git_runner::redact(url, &[]);
    shown.split(['?', '#']).next().map(str::to_string)
}

/// The directory `git clone` makes for `url`: the last path part without a trailing `.git`.
fn default_dir(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let trimmed = trimmed.trim_end_matches('/');
    trimmed
        .rsplit(['/', ':'])
        .next()
        .unwrap_or(trimmed)
        .to_string()
}
