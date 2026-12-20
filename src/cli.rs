//! Command line (clap): `stw status | tidy plan | tidy apply | tidy restore | tidy history | sync`, the shared options, workspace selection and
//! the exit code of a run.
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use serde_json::{Value, json};

use crate::error::{Error, Kind, Result, exit};
use crate::github::GithubState;
use crate::output::{self, print_json};
use crate::repo::{self, RepoRef};
use crate::{
    absorb, add, carryover, dev, git_runner, lint_files, lint_pr, lint_pr_cmd, oplog, prove,
    restack_apply, restack_plan, status, status_all, status_review, status_stats, sync, tidy,
    tidy_apply, tidy_history, tidy_similarity,
};
#[path = "cli/change.rs"]
mod change_cmd;
use change_cmd::*;

#[path = "cli/status.rs"]
mod status_cmd;
use status_cmd::*;

#[path = "cli/review.rs"]
mod review_cmd;
use review_cmd::*;

#[path = "cli/common.rs"]
mod common_cmd;
use common_cmd::*;

#[path = "cli/ready_check.rs"]
mod ready_check_cmd;
use ready_check_cmd::*;

#[path = "cli/watch.rs"]
mod watch_cmd;
use watch_cmd::*;

#[path = "cli/lint.rs"]
mod lint_cmd;
use lint_cmd::*;

#[path = "cli/prove.rs"]
mod prove_cmd;
use prove_cmd::*;

#[path = "cli/absorb.rs"]
mod absorb_cmd;
use absorb_cmd::*;

#[path = "cli/restack.rs"]
mod restack_cmd;
use restack_cmd::*;

#[path = "cli/oplog.rs"]
mod oplog_cmd;
use oplog_cmd::*;

pub use status_cmd::{parse_timeout, MIN_TIMEOUT, MAX_TIMEOUT};

const EXIT_CODES: &str = "\
Exit codes:
  0  everything asked for worked
  1  the command ran, but a repository could not be read, `sync` failed in one, `tidy apply`
     failed a step (a branch, worktree, registration or the exclude file), `tidy restore` left an
     entry not restored, or `sync restore` found no run or left an entry unrestored
  2  usage error or unusable workspace (nothing was done)

--json prints one JSON object with \"schema_version\" (see README.md).";

const AGENT_HELP: &str = "For AI agents: https://wstein.github.io/sourcesteward/agents/";

#[derive(Parser)]
#[command(
    name = "stw",
    version,
    about = "SourceSteward: Plan Git changes, inspect branch history, and hand off work across repositories.",
    after_help = EXIT_CODES,
    subcommand_required = true,
    arg_required_else_help = true
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Where am I in every repository (read-only)
    #[command(after_help = EXIT_CODES)]
    Status(StatusArgs),
    /// Branch cleanup: `plan` shows it, `apply` carries it out, `restore` undoes it
    #[command(subcommand_required = true, arg_required_else_help = true, after_help = EXIT_CODES)]
    Tidy {
        #[command(subcommand)]
        command: TidyCommand,
    },
    /// Fast-forward every repository to its upstream (--plan or --dry-run only shows what it would do)
    #[command(after_help = EXIT_CODES)]
    Sync(SyncArgs),
    /// Bind an existing GitHub repository as a project (git submodule) of the workspace; one local commit
    #[command(after_help = EXIT_CODES)]
    Add(AddArgs),
    /// Check the read-only preconditions for marking a pull request ready
    ReadyCheck(ReadyCheckArgs),
    /// Review saved Changes locally or compare pull-request heads
    #[command(subcommand_required = true, arg_required_else_help = true, after_help = LOCAL_REVIEW_HELP)]
    Review {
        #[command(subcommand)]
        command: ReviewCommand,
    },
    /// Prove locally that a rewritten branch is the old one rebased and nothing else (read-only, no network)
    #[command(after_help = PROVE_HELP)]
    Prove(ProveArgs),
    /// Plan where the staged changes would go: the unpushed commit that owns each hunk (read-only, writes nothing)
    #[command(after_help = ABSORB_HELP)]
    Absorb(AbsorbArgs),
    /// Predict a rebase (`plan`, read-only), or replay one branch (`prepare`, `apply`, `undo`)
    #[command(subcommand_required = true, arg_required_else_help = true, after_help = EXIT_CODES)]
    Restack {
        #[command(subcommand)]
        command: RestackCommand,
    },
    /// The op log: ref changes (timeline), rewrites of a commit (evolog), undo of one branch and the opt-in git hooks that write it
    #[command(subcommand_required = true, arg_required_else_help = true, after_help = OPLOG_HELP)]
    Oplog {
        #[command(subcommand)]
        command: OplogCommand,
    },
    /// Changes the repository: takes back an operation of sync, tidy, absorb or restack (journal; `redo` puts it back)
    #[command(long_about = crate::undo::HELP)]
    Undo(crate::undo::UndoArgs),
    /// Changes the repository: puts back an operation that `stw undo` took back (journal)
    #[command(long_about = crate::undo::REDO_HELP)]
    Redo(crate::undo::RedoArgs),
    /// Reads the open changes: a change is the unit of work instead of a branch
    #[command(long_about = "Reads the open changes (no subcommand): a change is the unit of work instead of a branch.\n`start`, `save`, `repair`, `publish`, `land`, `abandon` and `reopen` write.", after_help = crate::change::HELP)]
    Change(crate::change::ChangeArgs),
    /// Claim a local branch or Change, or check who holds its claim
    Claim(crate::change::ClaimArgs),
    /// Save and resume a local task checkpoint
    Worktree {
        #[command(subcommand)]
        command: crate::worktree::WorktreeCommand,
    },
    /// Inspect published PR changes or compare local revisions without checking them out
    Inspect {
        #[command(subcommand)]
        source: InspectSource,
    },
    /// Watch GitHub activity and print transitions (read-only)
    #[command(after_help = WATCH_HELP)]
    Watch(WatchArgs),
    /// Check work products against the working rules (read-only)
    #[command(subcommand_required = true, arg_required_else_help = true, after_help = EXIT_CODES)]
    Lint {
        #[command(subcommand)]
        command: LintCommand,
    },
    #[command(hide = true)]
    Dev {
        #[command(subcommand)]
        command: DevCommand,
    },
}

#[derive(Subcommand)]
enum InspectSource {
    /// Compare a GitHub pull request using its pinned base and head
    Github {
        repo: String,
        #[arg(value_parser = clap::value_parser!(u64).range(1..))]
        pr: u64,
    },
    /// Compare local commits using their merge base
    Git {
        repo: PathBuf,
        base: String,
        head: String,
    },
}

#[derive(Subcommand)]
enum TidyCommand {
    /// Which local branches and worktree registrations can be cleaned up (read-only, deletes nothing)
    #[command(after_help = EXIT_CODES)]
    Plan(TidyArgs),
    /// Carry out the plan: delete the local branches it marks `delete`, manifest first; undo with `restore`
    #[command(after_help = EXIT_CODES)]
    Apply(ApplyArgs),
    /// Re-create branches deleted by `apply` from the manifest (never overwrites)
    #[command(after_help = EXIT_CODES)]
    Restore(RestoreArgs),
    /// List the stored manifests (the journals of `apply`), newest first, with the number of branches each recorded and
    /// how many `restore` could create now (read-only)
    #[command(after_help = EXIT_CODES)]
    History(HistoryArgs),
}

#[derive(Subcommand)]
enum DevCommand {
    /// Generate Markdown for the public command tree
    CommandReference {
        /// Write the generated Markdown to this path instead of stdout
        #[arg(long, value_name = "PATH")]
        write: Option<PathBuf>,
    },
    PatchId {
        repo: PathBuf,
        revs: Vec<String>,
    },
}

fn cli_command() -> clap::Command {
    fn with_agent_footer(existing: Option<&clap::builder::StyledStr>) -> clap::builder::StyledStr {
        let mut footer = existing.cloned().unwrap_or_default();
        if existing.is_some() {
            footer.push_str("\n\n");
        }
        footer.push_str(AGENT_HELP);
        footer
    }

    fn add_agent_help(command: clap::Command) -> clap::Command {
        let short = with_agent_footer(command.get_after_help().or(command.get_after_long_help()));
        let long = with_agent_footer(command.get_after_long_help().or(command.get_after_help()));
        command
            .after_help(short)
            .after_long_help(long)
            .mut_subcommands(add_agent_help)
    }

    add_agent_help(Cli::command())
}

/// Generate the reference from the same command graph used by the CLI.
fn command_reference() -> String {
    use std::fmt::Write as _;
    fn render(command: &mut clap::Command, path: &str, output: &mut String) {
        writeln!(output, "## `{path}`\n\n```text").expect("writing to String cannot fail");
        for line in command.render_long_help().to_string().trim_end().lines() {
            writeln!(output, "{}", line.trim_end()).expect("writing to String cannot fail");
        }
        output.push_str("```\n\n");
        for child in command.get_subcommands_mut() {
            if child.is_hide_set() || child.get_name() == "help" {
                continue;
            }
            let path = format!("{path} {}", child.get_name());
            render(child, &path, output);
        }
    }

    let mut command = cli_command();
    command.build();
    let mut output = String::from(
        "# SourceSteward command reference\n\nGenerated from the Rust CLI by `stw dev command-reference`.\n\n",
    );
    render(&mut command, "stw", &mut output);
    output.pop();
    output
}

#[derive(Args)]
struct TidyArgs {
    #[command(flatten)]
    common: Common,
    /// Also list the branches that are kept
    #[arg(long)]
    all: bool,
    /// Backup branches (r9-*, r10-*, pre-restack*, archive/*, backup/*) whose tip commit is at least N days old are `delete`
    #[arg(long, value_name = "N", default_value_t = tidy::DEFAULT_BACKUP_DAYS)]
    backup_days: u64,
    /// A branch whose commits without an equal patch on the base all have a patch at least this similar (percent, 1 to 100)
    /// is `review` with the proof `similar-patches` (never `delete`)
    #[arg(long, value_name = "PCT", default_value_t = tidy_similarity::HIGH_PCT as u8,
          value_parser = clap::value_parser!(u8).range(1..=100), conflicts_with = "no_similarity")]
    similarity: u8,
    /// Lower threshold in percent (1 to 100, not above --similarity): between the two the class is `modified`, below `partial`
    #[arg(long, value_name = "PCT", default_value_t = tidy_similarity::LOW_PCT as u8,
          value_parser = clap::value_parser!(u8).range(1..=100), conflicts_with = "no_similarity")]
    similarity_low: u8,
    /// Do not compare commits by similarity (the plan is as without that stage; saves the time of the comparison)
    #[arg(long)]
    no_similarity: bool,
    /// Do not map the commits of a branch to the base by author, time and subject (no `rebase-identity`, no `landed via`
    /// from the commits; no pull request commit reads)
    #[arg(long)]
    no_rebase_evidence: bool,
    /// Under each branch of the text plan: the evidence that led to the decision, or the evidence that is missing
    /// (read-only; the decision and the JSON are the same, which already holds the data)
    #[arg(long)]
    explain: bool,
}

#[derive(Args)]
struct ApplyArgs {
    #[command(flatten)]
    common: Common,
    /// Act on this `stw tidy plan --json` output (each entry is verified again first) [default: a fresh plan]
    #[arg(long, value_name = "FILE")]
    plan: Option<PathBuf>,
    /// Where the manifest goes [default: the user's data directory, stw/manifests]
    #[arg(long, value_name = "DIR")]
    manifest_dir: Option<PathBuf>,
    /// Backup branches whose tip commit is at least N days old are `delete`
    #[arg(long, value_name = "N", default_value_t = tidy::DEFAULT_BACKUP_DAYS)]
    backup_days: u64,
}

#[derive(Args)]
struct RestoreArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
    /// Run ID printed by `apply` [default: the newest run]
    #[arg(long, value_name = "ID")]
    run: Option<String>,
    /// Only this branch
    #[arg(long, value_name = "NAME")]
    branch: Option<String>,
    /// Where the manifests are [default: the user's data directory, stw/manifests]
    #[arg(long, value_name = "DIR")]
    manifest_dir: Option<PathBuf>,
}

#[derive(Subcommand)]
enum SyncCommand {
    /// Move the branches of a sync run back to the tips they had before it: only where a branch still stands on the tip
    /// the run left (else `changed-since`, nothing touched). Pruned refs, stash reapplies and submodule moves stay
    #[command(after_help = EXIT_CODES)]
    Restore(SyncRestoreArgs),
}

#[derive(Args)]
struct SyncRestoreArgs {
    /// Workspace root (same as --root)
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,
    /// Run ID printed by `sync` [default: the highest run ID found in the workspace]
    #[arg(long, value_name = "ID")]
    run: Option<String>,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    root: Option<PathBuf>,
}

#[derive(Args)]
struct HistoryArgs {
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
    /// Most journals listed, 1 to 1024
    #[arg(long, value_name = "N", default_value_t = tidy_history::DEFAULT_LIMIT as u16,
          value_parser = clap::value_parser!(u16).range(1..=tidy_history::MAX_LIMIT as i64))]
    limit: u16,
    /// Where the manifests are [default: the user's data directory, stw/manifests]
    #[arg(long, value_name = "DIR")]
    manifest_dir: Option<PathBuf>,
}

#[derive(Args)]
struct SyncArgs {
    #[command(subcommand)]
    sub: Option<SyncCommand>,
    #[command(flatten)]
    common: Common,
    /// Fetch the remote-tracking refs of origin (not with --offline) and print what a run would do; change nothing else
    /// (alias: --dry-run)
    #[arg(long, conflicts_with = "apply", overrides_with = "plan")]
    plan: bool,
    /// Alias of --plan
    #[arg(long, conflicts_with = "apply", overrides_with = "dry_run")]
    dry_run: bool,
    /// Accepted and ignored: sync runs by default (kept so that earlier calls still work); not in the help
    #[arg(long, hide = true)]
    apply: bool,
    /// Fetch with --prune: delete remote-tracking refs of origin (refs/remotes/origin/* only) that are gone there.
    /// Overrides fetch.prune. With --plan it prunes as a run does
    #[arg(long, conflicts_with = "no_prune")]
    prune: bool,
    /// Fetch without pruning (overrides fetch.prune for a fetch by the installed git)
    #[arg(long)]
    no_prune: bool,
    /// Rebase a diverged branch (ahead and behind its upstream) onto the fetched upstream, with the installed git: a
    /// conflict stops the rebase as git leaves it. Without --rebase and --merge a diverged branch is only reported.
    /// The Git configuration (pull.rebase, branch.<name>.rebase, rebase.autoStash, ...) is not followed
    #[arg(long, conflicts_with = "merge")]
    rebase: bool,
    /// Merge the fetched upstream into a diverged branch (the only way to get a merge commit; a branch that can be
    /// fast-forwarded is still fast-forwarded), with the installed git
    #[arg(long)]
    merge: bool,
    /// Stash local changes of tracked files around a --rebase or --merge and reapply them (git's autostash); without
    /// it a rebase or merge is refused while tracked files have changes
    #[arg(long, conflicts_with = "no_autostash")]
    autostash: bool,
    /// Never stash (the default): --rebase and --merge refuse a repository with local changes of tracked files
    #[arg(long)]
    no_autostash: bool,
    /// Also move each pinned (detached) submodule to the commit the superproject records when that is a
    /// fast-forward: git submodule sync and update --no-fetch --checkout; never a clone, init or extra fetch. An
    /// uninitialized submodule or a missing commit is reported as unreachable. --plan says what would move
    #[arg(long)]
    submodules: bool,
    /// Also handle the agent-rules checkout (the submodule .agents of a whr workspace): fetch it and
    /// fast-forward HEAD to origin's default branch; with --plan it fetches origin and only reports. Refuses only to protect local
    /// changes or local commits. Never runs install.sh
    #[arg(long)]
    rules: bool,
    /// agent-rules checkout [default: <workspace>/.agents]
    #[arg(long, value_name = "PATH")]
    rules_path: Option<PathBuf>,
    /// With --rules: accepted `Name <email>` (repeatable). Not enforced. An author or committer other than the
    /// configured git identity is listed and does not refuse the update. Committer enforcement is deferred
    #[arg(long = "owner-identity", value_name = "NAME <EMAIL>")]
    owner_identity: Vec<String>,
    /// With --rules: accepted `Name <email>` (repeatable). Not enforced. Committer enforcement is deferred
    #[arg(long = "allowed-committer", value_name = "NAME <EMAIL>")]
    allowed_committer: Vec<String>,
}

#[derive(Args)]
struct AddArgs {
    /// OWNER/REPO of an existing repository, or REPO (the owner of the workspace's GitHub origin is used)
    spec: String,
    /// Where the project goes, relative to the workspace [default: projects/REPO]
    path: Option<String>,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
    /// Run every check and change nothing
    #[arg(long)]
    dry_run: bool,
    /// Workspace root, the top level of its git repository [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    root: Option<PathBuf>,
}

/// Parse the arguments, run, and return the process exit code.
pub fn main() -> ExitCode {
    let cli = match cli_command()
        .try_get_matches()
        .and_then(|mut matches| Cli::from_arg_matches_mut(&mut matches))
    {
        Ok(c) => c,
        Err(e) => {
            let _ = e.print();
            return ExitCode::from(if e.use_stderr() {
                exit::USAGE
            } else {
                exit::OK
            });
        }
    };
    match run(cli.command) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("stw: {e}");
            ExitCode::from(if e.kind() == Kind::Usage {
                exit::USAGE
            } else {
                exit::FAILED
            })
        }
    }
}

fn run_add(a: AddArgs) -> Result<u8> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let root = a
        .root
        .clone()
        .or_else(|| repo::add_root(&cwd))
        .ok_or_else(|| {
            Error::usage(
                "no workspace root: pass --root PATH, run inside the workspace, or set STW_ROOT",
            )
        })?;
    let root = add::absolute_root(&root)?;
    let origin_owner = repo::open_isolated(&root)
        .ok()
        .and_then(|r| repo::slug(&r))
        .and_then(|slug| slug.split('/').next().map(str::to_string));
    let req = add::parse_request(&a.spec, a.path.as_deref(), origin_owner.as_deref())?;
    let github = GithubState::discover(false);
    let cloner = add::GixCloner {
        credentials: github.client().map(|c| c.basic_auth()),
    };
    let report = add::add(&root, &req, &cloner, git_runner::shared(), a.dry_run)?;
    if a.json {
        print_json(&report.to_json(&output::p2s(&root)));
    } else if report.dry_run {
        println!(
            "would add {}/{} as {} in {} (dry run, nothing changed)",
            report.owner,
            report.repo,
            report.path,
            output::p2s(&root)
        );
    } else {
        println!(
            "added {}/{} as {} in {}: commit {} records {}",
            report.owner,
            report.repo,
            report.path,
            output::p2s(&root),
            output::short(report.commit.as_deref().unwrap_or("")),
            output::short(report.gitlink.as_deref().unwrap_or(""))
        );
    }
    Ok(exit::OK)
}

/// `stw sync restore`: any sync option given with it is a usage error (nothing is done).
fn run_sync_restore(
    r: SyncRestoreArgs,
    common: &Common,
    sync_flags: [(&str, bool); 14],
) -> Result<u8> {
    let given = sync_flags
        .iter()
        .find(|(_, on)| *on)
        .map(|(n, _)| *n)
        .or(common.offline.then_some("--offline"))
        .or((!common.repos.is_empty()).then_some("--repo"));
    if let Some(name) = given {
        return Err(Error::usage(format!(
            "{name} does not apply to stw sync restore"
        )));
    }
    if let Some(id) = &r.run {
        if git_runner::RunId::parse(id).is_none() {
            return Err(Error::usage(
                "--run needs a run ID as printed by stw sync (YYYYMMDDTHHMMSS[uuuuuu]Z-xxxxxxxx)",
            ));
        }
    }
    let roots = [r.path.clone(), r.root.clone(), common.root.clone()];
    if roots.iter().flatten().count() > 1 {
        return Err(Error::usage(
            "name the workspace once: PATH or --root, not both",
        ));
    }
    let json = r.json || common.json;
    let c = Common {
        json,
        offline: true,
        root: roots.into_iter().flatten().next(),
        repos: Vec::new(),
    };
    let ws = workspace(&c, None)?;
    let result = sync::restore::restore(&ws.repos, r.run.as_deref());
    if json {
        print_json(&sync::restore::to_json(
            &ws.root,
            &result,
            rejected_json(&ws.rejected),
        ));
    } else if let Some((code, message)) = &result.error {
        return Err(Error::repository(format!("sync: {code}: {message}")));
    } else {
        print!("{}", sync::restore::render_human(&result));
        for n in rejected_notices(&ws.rejected) {
            println!("({n})");
        }
    }
    Ok(if result.failed() {
        exit::FAILED
    } else {
        exit::OK
    })
}

fn run_apply(a: ApplyArgs) -> Result<u8> {
    let ws = workspace(&a.common, None)?;
    let dir = manifest_dir(a.manifest_dir.clone())?;
    let wanted = match &a.plan {
        Some(f) => Some(tidy_apply::read_plan_file(f)?),
        None => None,
    };
    let now = tidy::now_secs();
    let popts = tidy::PlanOpts {
        backup_days: a.backup_days,
        now,
        similarity: None,
        rebase: false,
    };
    let aopts = tidy_apply::ApplyOpts {
        manifest_dir: dir,
        run_id: tidy_apply::new_run_id(),
        now,
    };
    let plans = repo::for_each(&ws.repos, |r| {
        tidy::plan_repo(r, ws.github.client(), a.common.offline, &popts)
    });
    let mut list = Vec::new();
    for (r, plan) in ws.repos.iter().zip(&plans) {
        let w: Option<&[tidy_apply::Planned]> = match &wanted {
            None => None,
            Some(all) => Some(
                all.iter()
                    .find(|(p, _)| same_path(p, &r.path))
                    .map(|(_, l)| l.as_slice())
                    .unwrap_or(&[]),
            ),
        };
        list.push(tidy_apply::apply_repo(r, plan, w, &aopts));
    }
    if let Some(all) = &wanted {
        for (p, _) in all {
            if !ws.repos.iter().any(|r| same_path(p, &r.path)) {
                list.push(tidy_apply::ApplyRepo {
                    name: p.clone(),
                    path: p.clone(),
                    error: Some("the plan names a repository that is not in this workspace".into()),
                    ..Default::default()
                });
            }
        }
    }
    if a.common.json {
        let mut v = tidy_apply::apply_to_json(&ws.root, &aopts.run_id, &list);
        if let Value::Object(m) = &mut v {
            m.insert("rejected_paths".into(), rejected_json(&ws.rejected));
        }
        print_json(&v);
    } else {
        print!("{}", tidy_apply::apply_render_human(&aopts.run_id, &list));
        print_notices(&ws.rejected);
    }
    Ok(if list.iter().any(|r| r.failed()) {
        exit::FAILED
    } else {
        exit::OK
    })
}

/// The `stw` command as a user types it, for the version error of the git runner (`stw needs Git 2.41 or newer for
/// review carry-over (found 2.40.1)`). A fixed string per command; no argument text.
fn git_command_label(command: &Command) -> &'static str {
    match command {
        Command::Status(a) if a.fetch => "status --fetch",
        Command::Status(_) => "status",
        Command::Add(_) => "add",
        Command::Worktree { .. } => "worktree",
        Command::Change(_) => "change",
        Command::Claim(_) => "claim",
        Command::Sync(SyncArgs {
            sub: Some(SyncCommand::Restore(_)),
            ..
        }) => "sync restore",
        Command::Sync(a) if a.submodules => "sync --submodules",
        Command::Sync(_) => "sync",
        Command::Review {
            command: ReviewCommand::CarryOver(_),
        } => "review carry-over",
        Command::Review {
            command: ReviewCommand::Local(_),
        } => "review",
        Command::Prove(_) => "prove",
        Command::Absorb(_) => "absorb",
        Command::ReadyCheck(_) => "ready-check",
        Command::Lint {
            command: LintCommand::Review(_),
        } => "lint review",
        // these start no git (gix only); a new command must be named here on purpose
        Command::Tidy { .. }
        | Command::Restack { .. }
        | Command::Oplog { .. }
        | Command::Undo(_)
        | Command::Redo(_)
        | Command::Lint { .. }
        | Command::Inspect { .. }
        | Command::Watch(_)
        | Command::Dev { .. } => "this step",
    }
}

fn print_conflict_result(command: &str, result: Result<Value>) -> Result<u8> {
    let (doc, code) = match result {
        Ok(doc) => {
            let stale = doc["stale"].as_array().is_some_and(|pins| !pins.is_empty());
            (doc, if stale { exit::FAILED } else { exit::OK })
        }
        Err(error) => (
            json!({"schema_version": 1, "command": command, "outcome": "refused", "blocker": error.to_string()}),
            if error.kind() == Kind::Usage {
                exit::USAGE
            } else {
                exit::FAILED
            },
        ),
    };
    print_json(&doc);
    Ok(code)
}

fn run(command: Command) -> Result<u8> {
    git_runner::shared().set_command(git_command_label(&command));
    let failed = |any: bool| if any { exit::FAILED } else { exit::OK };
    match command {
        Command::Status(a) => run_status(a),
        Command::ReadyCheck(a) => run_ready_check(a),
        Command::Tidy {
            command: TidyCommand::Plan(a),
        } => {
            if a.similarity_low > a.similarity {
                return Err(Error::usage(format!(
                    "--similarity-low ({}) must not be above --similarity ({})",
                    a.similarity_low, a.similarity
                )));
            }
            let ws = workspace(&a.common, None)?;
            let opts = tidy::PlanOpts {
                backup_days: a.backup_days,
                now: tidy::now_secs(),
                similarity: (!a.no_similarity).then(|| tidy::Similarity {
                    high: u32::from(a.similarity),
                    low: u32::from(a.similarity_low),
                }),
                rebase: !a.no_rebase_evidence,
            };
            let plans = repo::for_each(&ws.repos, |r| {
                tidy::plan_repo(r, ws.github.client(), a.common.offline, &opts)
            });
            if a.common.json {
                let mut v = tidy::to_json(&ws.root, &ws.github, &plans);
                if let Value::Object(m) = &mut v {
                    m.insert("rejected_paths".into(), rejected_json(&ws.rejected));
                }
                print_json(&v);
            } else {
                if a.explain {
                    print!("{}", tidy::render_explained(&plans, a.all));
                } else {
                    print!("{}", tidy::render_human(&plans, a.all));
                }
                print_notices(&ws.rejected);
                if let Some(n) = &ws.github.note {
                    println!("({n})");
                }
            }
            Ok(failed(plans.iter().any(|p| p.error.is_some())))
        }
        Command::Tidy {
            command: TidyCommand::Apply(a),
        } => run_apply(a),
        Command::Tidy {
            command: TidyCommand::Restore(a),
        } => {
            let dir = manifest_dir(a.manifest_dir.clone())?;
            let r = tidy_apply::restore(&dir, a.run.as_deref(), a.branch.as_deref())?;
            if a.json {
                print_json(&tidy_apply::restore_to_json(&r));
            } else {
                print!("{}", tidy_apply::restore_render_human(&r));
            }
            Ok(failed(!r.complete()))
        }
        Command::Tidy {
            command: TidyCommand::History(a),
        } => {
            let dir = manifest_dir(a.manifest_dir.clone())?;
            let h = tidy_history::history(&dir, usize::from(a.limit))?;
            if a.json {
                print_json(&tidy_history::to_json(&h));
            } else {
                print!("{}", tidy_history::render_human(&h));
            }
            Ok(exit::OK)
        }
        Command::Add(a) => run_add(a),
        Command::Worktree { command } => crate::worktree::run(command),
        Command::Undo(args) => Ok(crate::undo::run(args, |root, name| {
            Ok(selected_repo(root, Some(name))?.path)
        })),
        Command::Redo(args) => Ok(crate::undo::run_redo(args, |root, name| {
            Ok(selected_repo(root, Some(name))?.path)
        })),
        Command::Change(args) => run_change(args),
        Command::Claim(args) => run_claim(args),
        Command::Inspect { source } => {
            let report = match source {
                InspectSource::Github { repo, pr } => crate::inspect::published(&repo, pr),
                InspectSource::Git { repo, base, head } => {
                    crate::inspect::local(&repo, &base, &head)
                }
            };
            print_json(&serde_json::to_value(&report).expect("inspection report uses JSON values"));
            Ok(failed(!report.complete()))
        }
        Command::Watch(a) => run_watch(a),
        Command::Sync(SyncArgs {
            sub: Some(SyncCommand::Restore(r)),
            common,
            plan,
            dry_run,
            apply,
            prune,
            no_prune,
            submodules,
            rules,
            rules_path,
            rebase,
            merge,
            autostash,
            no_autostash,
            owner_identity,
            allowed_committer,
        }) => run_sync_restore(
            r,
            &common,
            [
                ("--plan", plan),
                ("--dry-run", dry_run),
                ("--apply", apply),
                ("--prune", prune),
                ("--no-prune", no_prune),
                ("--submodules", submodules),
                ("--rules", rules),
                ("--rules-path", rules_path.is_some()),
                ("--rebase", rebase),
                ("--merge", merge),
                ("--autostash", autostash),
                ("--no-autostash", no_autostash),
                ("--owner-identity", !owner_identity.is_empty()),
                ("--allowed-committer", !allowed_committer.is_empty()),
            ],
        ),
        Command::Sync(a) => {
            if !a.rules && (!a.owner_identity.is_empty() || !a.allowed_committer.is_empty()) {
                return Err(Error::usage(
                    "--owner-identity and --allowed-committer apply to --rules only",
                ));
            }
            let parse_all = |flag: &str, raw: &[String]| -> Result<Vec<crate::lint_pr::Identity>> {
                raw.iter()
                    .map(|r| {
                        lint_pr_cmd::parse_identity(r).ok_or_else(|| {
                            Error::usage(format!("{flag} {r:?} is not \"Name <email>\""))
                        })
                    })
                    .collect()
            };
            let owners = parse_all("--owner-identity", &a.owner_identity)?;
            let committers = parse_all("--allowed-committer", &a.allowed_committer)?;
            let ws = workspace(&a.common, a.rules_path.as_deref())?;
            // sync acts unless --plan or --dry-run asks for the preview; --apply is an ignored alias
            let execute = !(a.plan || a.dry_run);
            let opts = sync::Opts {
                apply: execute,
                offline: a.common.offline,
                prune: if a.prune {
                    sync::fetch::Prune::On
                } else if a.no_prune {
                    sync::fetch::Prune::Off
                } else {
                    sync::fetch::Prune::Unset
                },
                submodules: a.submodules,
                diverged: if a.rebase {
                    sync::Diverged::Rebase
                } else if a.merge {
                    sync::Diverged::Merge
                } else {
                    sync::Diverged::Skip
                },
                autostash: if a.autostash {
                    Some(true)
                } else if a.no_autostash {
                    Some(false)
                } else {
                    None
                },
                // one ID for the whole run; a plan journals nothing
                run_id: execute.then(sync::journal::new_run_id),
            };
            let mut list = sync::sync_repos(&ws.repos, ws.github.client(), &opts);
            sync::rejected_pass(&ws.rejected, &mut list, &opts);
            if a.submodules {
                let root = PathBuf::from(&ws.root);
                let rules_dir = sync::rules::checkout_path(&root, a.rules_path.as_deref());
                sync::submodule_pass(
                    &root,
                    &mut list,
                    &opts,
                    a.common.repos.is_empty(),
                    &rules_dir,
                );
            }
            let ropts = sync::rules::RulesOpts {
                path: a.rules_path.clone(),
                update: a.rules,
                apply: execute,
                offline: a.common.offline,
                owners,
                committers,
            };
            let rules =
                sync::rules::agent_rules(&PathBuf::from(&ws.root), ws.github.client(), &ropts);
            if a.common.json {
                let mut v = sync::to_json(&ws.root, execute, &list, &opts);
                if let Value::Object(m) = &mut v {
                    m.insert("agent_rules".into(), sync::rules::to_json(&rules));
                }
                print_json(&v);
            } else {
                print!("{}", sync::render_human(execute, &list, &opts));
                print!("{}", sync::rules::render_human(&rules));
            }
            Ok(failed(
                list.iter().any(|s| {
                    matches!(
                        s.result.as_str(),
                        "error" | "conflict" | "autostash-conflict"
                    )
                }) || rules.action == "refused",
            ))
        }
        Command::Review {
            command: ReviewCommand::CarryOver(a),
        } => run_carry_over(a),
        Command::Review {
            command: ReviewCommand::Local(command),
        } => Ok(command.run()),
        Command::Prove(a) => run_prove(a),
        Command::Absorb(a) => run_absorb(a),
        Command::Restack {
            command: RestackCommand::Plan(a),
        } => run_restack_plan(a),
        Command::Restack {
            command: RestackCommand::Prepare(a),
        } => run_restack_prepare(a),
        Command::Restack {
            command: RestackCommand::Apply(a),
        } => run_restack_apply(a),
        Command::Restack {
            command: RestackCommand::Undo(a),
        } => run_restack_undo(a),
        Command::Restack {
            command:
                RestackCommand::ConflictReport {
                    repo,
                    store,
                    onto,
                    branches,
                },
        } => print_conflict_result(
            "restack conflict-report",
            crate::conflict_report::create(&repo, &store, &onto, &branches),
        ),
        Command::Restack {
            command: RestackCommand::ShowConflict { repo, store, id },
        } => print_conflict_result(
            "restack show-conflict",
            crate::conflict_report::reopen(&repo, &store, &id),
        ),
        Command::Oplog { command } => match command {
            OplogCommand::Timeline(a) => run_oplog_timeline(a),
            OplogCommand::Evolog(a) => run_oplog_evolog(a),
            OplogCommand::UndoPlan(a) => run_oplog_undo_plan(a),
            OplogCommand::Undo(a) => run_oplog_undo(a),
            OplogCommand::Operations(a) => {
                let dir = match a.directory {
                    Some(d) => d,
                    None => std::env::current_dir()?,
                };
                crate::undo::operations(a.json, &dir, a.limit)
            }
            OplogCommand::Hooks { command } => run_oplog_hooks(command),
        },
        Command::Lint {
            command: LintCommand::Pr(a),
        } => run_lint_pr(a),
        Command::Lint {
            command: LintCommand::Review(a),
        } => run_lint_review(a),
        Command::Lint {
            command: LintCommand::PrText(a),
        } => run_lint_pr_text(a),
        Command::Dev {
            command: DevCommand::CommandReference { write },
        } => {
            let reference = command_reference();
            if let Some(path) = write {
                std::fs::write(path, reference)?;
            } else {
                print!("{reference}");
            }
            Ok(exit::OK)
        }
        Command::Dev {
            command: DevCommand::PatchId { repo, revs },
        } => {
            dev::patch_ids(&repo, &revs)?;
            Ok(exit::OK)
        }
    }
}
