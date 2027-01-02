//! Command line (clap): `stw status | tidy plan | tidy apply | tidy restore | tidy history | sync`, the shared options, workspace selection and
//! the exit code of a run.
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use serde_json::{json, Value};

use crate::error::{exit, Error, Kind, Result};
use crate::github::GithubState;
use crate::output::{self, print_json};
use crate::repo::{self, RepoRef};
use crate::{
    absorb, attach, carryover, dev, git_runner, lint_files, lint_pr, lint_pr_cmd, oplog, prove,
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

#[path = "cli/repo.rs"]
mod repo_cmd;

#[path = "cli/ci.rs"]
mod ci_cmd;
use ci_cmd::*;

#[path = "cli/ready_check.rs"]
mod ready_check_cmd;
use ready_check_cmd::*;

#[path = "cli/watch.rs"]
mod watch_cmd;
use watch_cmd::*;
#[path = "cli/watch_changes.rs"]
mod watch_changes;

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

#[path = "cli/dev.rs"]
mod dev_cmd;
use dev_cmd::*;

#[path = "cli/tidy.rs"]
mod tidy_cmd;
use tidy_cmd::*;

#[path = "cli/sync.rs"]
mod sync_cmd;
use sync_cmd::*;

#[path = "cli/attach.rs"]
mod attach_cmd;

#[path = "cli/files.rs"]
mod files_cmd;

#[path = "cli/record.rs"]
mod record_cmd;

#[path = "cli/inspect.rs"]
mod inspect_cmd;
use inspect_cmd::*;

#[path = "cli/topic.rs"]
mod topic_cmd;
use topic_cmd::*;

pub use status_cmd::{parse_timeout, MAX_TIMEOUT, MIN_TIMEOUT};

/// The exit codes of every command together, as `stw --help` lists them. The help of a single command takes the part
/// that applies to it, see `exit_help`.
const EXIT_CODES: &str = "\
Exit codes:
  0  everything asked for worked
  1  the command ran, but a repository could not be read, `sync` failed in one, `tidy apply`
     failed a step (a branch, worktree, registration or the exclude file), `tidy restore` left an
     entry not restored, or `sync restore` left an entry unrestored
  2  usage error or a refusal before writing (including `sync restore` with no run)";

/// What the footer of `command`, one of the commands below `stw`, says. The line about `--json` belongs to the
/// commands that have the option.
fn exit_help(command: &str, json: bool) -> String {
    let codes = match command {
        "sync" => {
            "Exit codes:
  0  everything asked for worked
  1  the command ran, but a repository could not be read, `sync` failed in one, or `sync restore`
     left an entry unrestored
  2  usage error or a refusal before writing (including `sync restore` with no run)"
        }
        "tidy" => {
            "Exit codes:
  0  everything asked for worked
  1  the command ran, but a repository could not be read, `tidy apply` failed a step (a branch,
     worktree, registration or the exclude file), or `tidy restore` left an entry not restored
  2  usage error or a refusal before writing"
        }
        "lint" => {
            "Exit codes:
  0  no finding of severity error
  1  a required read failed
  2  usage error
  3  at least one error finding"
        }
        _ => {
            "Exit codes:
  0  everything asked for worked
  1  the command ran and failed, for example because a repository could not be read
  2  usage error or a refusal before writing"
        }
    };
    if json {
        format!("{codes}\n\n--json prints one JSON object with \"schema_version\" (see README.md).")
    } else {
        codes.to_owned()
    }
}

const AGENT_HELP: &str = "For AI agents: https://wstein.github.io/sourcesteward/agents/";

#[derive(Parser)]
#[command(
    name = "stw",
    version,
    about = "Source Steward is a Git-native version control and collaboration system for people and autonomous coding agents.",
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
    /// Attach and update workspace submodules
    #[command(subcommand)]
    Repo(repo_cmd::Action),
    /// Where am I in every repository (read-only)
    #[command(visible_alias = "st", after_help = EXIT_CODES)]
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
    /// Fast-forward the current Stream from its remote, leaving Task checkouts alone
    #[command(after_help = EXIT_CODES)]
    Pull {
        /// Visit checked-out submodules, including nested ones.
        #[arg(long)]
        recursive: bool,
        /// Inspect the remote tips without changing refs, the index or files.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show what differs between the worktree, Records, Revisions or a Task, for reading or as a patch (read-only)
    #[command(after_help = EXIT_CODES)]
    Diff(crate::diff::Args),
    /// Changes the index: track new files, their contents are read at commit
    #[command(after_help = EXIT_CODES)]
    Add(files_cmd::FileArgs),
    /// Changes the index: stop tracking files and keep them
    #[command(after_help = EXIT_CODES)]
    Forget(files_cmd::FileArgs),
    /// Changes the worktree and index: delete tracked files whose contents a commit holds
    #[command(visible_alias = "rm", after_help = EXIT_CODES)]
    Remove(files_cmd::RemoveArgs),
    /// Move a tracked file without taking a snapshot of its contents
    #[command(visible_aliases = ["mv","move"], after_help = EXIT_CODES)]
    Rename(files_cmd::Pair),
    /// Copy a file and start tracking the new path
    #[command(visible_alias = "cp", after_help = EXIT_CODES)]
    Copy(files_cmd::Pair),
    /// Show a Record by its OID or edit the current Task’s Records
    #[command(subcommand)]
    Record(record_cmd::RecordAction),
    /// Changes the Task: exact alias of `record commit`
    #[command(after_help = EXIT_CODES)]
    Commit(record_cmd::CommitArgs),
    /// Changes the Task: exact alias of `record amend`
    #[command(before_help = record_cmd::AMEND_HELP, after_help = EXIT_CODES)]
    Amend(record_cmd::CommitArgs),
    /// Changes the Task: exact alias of `record reword`
    #[command(before_help = record_cmd::REWORD_HELP, after_help = EXIT_CODES)]
    Reword(record_cmd::RewordArgs),
    /// The tested commits of the default branch with their CI runs, jobs and change (read-only)
    Ci(CiArgs),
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
    /// Removed: use `stw change absorb`
    #[command(hide = true, disable_help_flag = true)]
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
    /// Changes the repository: takes back an operation of sync, tidy, restack or change absorb (journal; `redo` puts it back)
    #[command(long_about = crate::undo::HELP)]
    Undo(crate::undo::UndoArgs),
    /// Changes the repository: puts back an operation that `stw undo` took back (journal)
    #[command(long_about = crate::undo::REDO_HELP)]
    Redo(crate::undo::RedoArgs),
    /// A read-only page with the Tasks of repositories, at 127.0.0.1
    #[command(long_about = crate::serve::HELP)]
    Serve(crate::serve::ServeArgs),
    /// Create a new repository identity in the first clone only. Repeat to show the ID and default Stream.
    /// In another clone, fetch the existing state with git fetch origin refs/stw/v2/state:refs/stw/v2/state.
    Init {
        /// Register this branch as the default Stream when the default is unclear.
        #[arg(long)]
        stream: Option<String>,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Save a finished Task (short for `stw task save`)
    Save {
        id: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Land a finished Task on its Stream (short for `stw task land`)
    ///
    /// Requires CLEAR from an independent reviewer on the saved Revision.
    /// With a remote the Stream lands there, by a push; the local branch follows.
    Land(crate::task::LandArgs),
    /// Plan work in a repository with registered Streams
    Task {
        #[command(subcommand)]
        command: crate::task::Action,
    },
    /// Plan and read work items in a repository with registered Streams
    Wi {
        #[command(subcommand)]
        command: crate::work_item::Action,
    },
    /// Reads the open changes: a change is the unit of work instead of a branch
    #[command(long_about = "Reads the open changes (no subcommand): a change is the unit of work instead of a branch.\n`start`, `save`, `repair`, `publish`, `land`, `abandon` and `reopen` write.", after_help = crate::change::HELP)]
    Change(crate::change::ChangeArgs),
    /// Inspect, restore or drop edits kept aside by autostash
    Edits(crate::change::edits::EditsArgs),
    /// Check local record integrity (read-only)
    Doctor {
        #[command(subcommand)]
        command: crate::change::DoctorCommand,
    },
    /// Claim a local branch or Change, or check who holds its claim
    Claim(crate::change::ClaimArgs),
    /// Records of the data store under refs/stw/data: events of changes, decisions, backlog and more
    Data(crate::change::DataArgs),
    /// Send the default branch to origin, fast-forward only, without tags
    Push(crate::change::PushArgs),
    /// Short messages between agents, kept in this repository (data, never approvals)
    Message(crate::change::MessageArgs),
    /// Changes the filesystem: clone a repository with its data records (`git clone`, then `stw data fetch`)
    Clone(crate::change::CloneArgs),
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
    /// Land a topic branch on main: `plan` reads and writes a plan file, `apply` (owner only) pushes it fast-forward
    #[command(subcommand_required = true, arg_required_else_help = true, after_help = TOPIC_HELP)]
    Topic {
        #[command(subcommand)]
        command: TopicCommand,
    },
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

/// Parse the arguments, run, and return the process exit code.
pub fn main() -> ExitCode {
    let mut matches = match cli_command().try_get_matches() {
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
    if let Some(alias) = std::env::var_os("STW_AGENT") {
        eprintln!("warning: STW_AGENT is deprecated; use STW_ACTOR");
        if std::env::var_os("STW_ACTOR").is_some_and(|actor| actor != alias) {
            let mut parts = Vec::new();
            let mut command = &matches;
            let mut json = false;
            loop {
                json |= command.try_get_one::<bool>("json").ok().flatten() == Some(&true);
                let Some((name, child)) = command.subcommand() else {
                    break;
                };
                parts.push(name);
                command = child;
            }
            return ExitCode::from(crate::change::actor_conflict(&parts.join(" "), json));
        }
    }
    if let Some((name, args)) = matches.subcommand() {
        let command = if name == "change" {
            args.subcommand_name().unwrap_or(name)
        } else {
            name
        };
        let as_actor = if name == "review" {
            args.subcommand()
                .and_then(|(_, sub)| sub.try_get_one::<String>("agent").ok().flatten().cloned())
        } else {
            None
        };
        let _ = CHANGE_COMMAND.set((command.to_owned(), as_actor));
    }
    let cli = Cli::from_arg_matches_mut(&mut matches).unwrap_or_else(|e| e.exit());
    match run(cli.command) {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("stw: {e}");
            ExitCode::from(e.exit_code())
        }
    }
}

/// The `stw` command as a user types it, for the version error of the git runner (`stw needs Git 2.41 or newer for
/// review carry-over (found 2.40.1)`). A fixed string per command; no argument text.
fn git_command_label(command: &Command) -> &'static str {
    match command {
        Command::Diff(_) => "diff",
        Command::Status(a) if a.fetch => "status --fetch",
        Command::Status(_) => "status",
        Command::Repo(repo_cmd::Action::Attach(_)) => "repo attach",
        Command::Repo(_) => "repo bump",
        Command::Worktree { .. } => "worktree",
        Command::Init { .. } => "init",
        Command::Task { .. } => "task",
        Command::Save { .. } => "task save",
        Command::Wi { .. } => "wi",
        Command::Land(_) => "task land",
        Command::Serve(_) => "serve",
        Command::Change(_) => "change",
        Command::Edits(_) => "edits",
        Command::Add(_) => "add",
        Command::Forget(_) => "forget",
        Command::Remove(_) => "remove",
        Command::Rename(_) => "rename",
        Command::Copy(_) => "copy",
        Command::Record(record_cmd::RecordAction::Copy(_)) => "record copy",
        Command::Record(record_cmd::RecordAction::Show(_)) => "record show",
        Command::Record(record_cmd::RecordAction::Commit(_)) | Command::Commit(_) => {
            "record commit"
        }
        Command::Record(record_cmd::RecordAction::Amend(_)) | Command::Amend(_) => "record amend",
        Command::Record(record_cmd::RecordAction::Reword(_)) | Command::Reword(_) => {
            "record reword"
        }
        Command::Claim(_) => "claim",
        Command::Data(_) => "data",
        Command::Push(_) => "push",
        Command::Message(_) => "message",
        Command::Clone(_) => "clone",
        Command::Sync(SyncArgs {
            sub: Some(SyncCommand::Restore(_)),
            ..
        }) => "sync restore",
        Command::Sync(a) if a.submodules => "sync --submodules",
        Command::Sync(_) => "sync",
        Command::Pull { .. } => "pull",
        Command::Review {
            command: ReviewCommand::CarryOver(_),
        } => "review carry-over",
        Command::Review {
            command: ReviewCommand::Local(_),
        } => "review",
        Command::Prove(_) => "prove",
        Command::Absorb(_) => "absorb",
        Command::ReadyCheck(_) => "ready-check",
        Command::Topic { .. } => "topic",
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
        | Command::Ci(_)
        | Command::Watch(_)
        | Command::Doctor { .. }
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
        Command::Diff(args) => crate::diff::run(args),
        Command::Status(a) => run_status(a),
        Command::ReadyCheck(a) => run_ready_check(a),
        Command::Add(args) => files_cmd::add(args),
        Command::Forget(args) => files_cmd::forget(args),
        Command::Remove(args) => files_cmd::remove(args),
        Command::Rename(args) => files_cmd::pair(args, true),
        Command::Copy(args) => files_cmd::pair(args, false),
        Command::Record(record_cmd::RecordAction::Copy(args)) => record_cmd::copy(args),
        Command::Record(record_cmd::RecordAction::Show(args)) => record_cmd::show(args),
        Command::Record(record_cmd::RecordAction::Commit(args)) | Command::Commit(args) => {
            record_cmd::commit(args, false)
        }
        Command::Record(record_cmd::RecordAction::Amend(args)) | Command::Amend(args) => {
            record_cmd::commit(args, true)
        }
        Command::Record(record_cmd::RecordAction::Reword(args)) | Command::Reword(args) => {
            record_cmd::reword(args)
        }
        Command::Ci(a) => run_ci(a),
        Command::Topic { command } => run_topic(command),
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
        Command::Repo(action) => repo_cmd::run(action),
        Command::Worktree { command } => crate::worktree::run(command),
        Command::Undo(args) => Ok(crate::undo::run(args, |root, name| {
            Ok(selected_repo(root, Some(name))?.path)
        })),
        Command::Redo(args) => Ok(crate::undo::run_redo(args, |root, name| {
            Ok(selected_repo(root, Some(name))?.path)
        })),
        Command::Init { json, stream } => crate::task::init(stream.as_deref(), json),
        Command::Task { command } => crate::task::run(command),
        Command::Wi { command } => crate::work_item::run(command),
        Command::Land(args) => crate::task::land(&args),
        Command::Save { id, json } => crate::task::run(crate::task::Action::Save { id, json }),
        Command::Serve(args) => crate::serve::run(args),
        Command::Change(args) => run_change(args),
        Command::Edits(args) => Ok(crate::change::edits::run(args, |root, name| {
            Ok(selected_repo(root, Some(name))?.path)
        })),
        Command::Doctor { command } => Ok(crate::change::run_doctor(command)),
        Command::Claim(args) => run_claim(args),
        Command::Data(args) => run_data(args),
        Command::Push(args) => Ok(crate::change::run_push(args, selected_repo)),
        Command::Message(args) => run_message(args),
        Command::Clone(args) => run_clone(args),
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
        Command::Pull { recursive, dry_run } => sync::stream::run(recursive, dry_run),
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
                rebase: a.rebase,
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
            OplogCommand::Operations(a) => history_result(
                "oplog operations",
                a.json,
                (|| {
                    let dir = match a.directory {
                        Some(d) => d,
                        None => std::env::current_dir()?,
                    };
                    crate::undo::operations(a.json, &dir, a.limit)
                })(),
            ),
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

/// One invocation can save several Changes, including implicit saves before review.
/// The explicit review identity also applies to the save that precedes the request.
pub(crate) static CHANGE_COMMAND: std::sync::OnceLock<(String, Option<String>)> =
    std::sync::OnceLock::new();

#[cfg(test)]
pub(crate) mod next_command_tests {
    use clap::Parser;

    pub(crate) fn next_command_parses(command: &str) -> bool {
        let Some(words) = next_command_words(command) else {
            return false;
        };
        if words.first().map(String::as_str) != Some("stw") {
            return false;
        }
        match super::Cli::try_parse_from(words) {
            Ok(_) => true,
            Err(error) => matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ),
        }
    }

    pub(crate) fn next_command_words(command: &str) -> Option<Vec<String>> {
        let mut words = Vec::new();
        let mut word = String::new();
        let mut quote = None;
        let mut escaped = false;
        let mut started = false;
        for c in command.chars() {
            if escaped {
                word.push(c);
                started = true;
                escaped = false;
            } else if c == '\\' && quote != Some('\'') {
                started = true;
                escaped = true;
            } else if quote == Some(c) {
                quote = None;
            } else if quote.is_none() && (c == '\'' || c == '"') {
                quote = Some(c);
                started = true;
            } else if quote.is_none() && c.is_whitespace() {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            } else {
                word.push(c);
                started = true;
            }
        }
        if quote.is_some() || escaped {
            return None;
        }
        if started {
            words.push(word);
        }
        Some(words)
    }

    fn undo_command_examples(syntax: &syn::File) -> Vec<String> {
        let implementation = syntax.items.iter().find_map(|item| match item {
            syn::Item::Impl(item) if matches!(item.self_ty.as_ref(), syn::Type::Path(path) if path.path.is_ident("Cmd")) => Some(item),
            _ => None,
        }).expect("undo Cmd implementation not found");
        let method = implementation
            .items
            .iter()
            .find_map(|item| match item {
                syn::ImplItem::Fn(method) if method.sig.ident == "name" => Some(method),
                _ => None,
            })
            .expect("undo Cmd::name not found");
        let arms = match method.block.stmts.as_slice() {
            [syn::Stmt::Expr(syn::Expr::Match(value), None)] => &value.arms,
            _ => panic!("undo Cmd::name must expose its command names"),
        };
        let mut variants = std::collections::BTreeSet::new();
        let mut commands = Vec::new();
        for arm in arms {
            let syn::Pat::Path(path) = &arm.pat else {
                panic!("unsupported undo command pattern")
            };
            let variant = path
                .path
                .segments
                .last()
                .expect("empty undo command pattern")
                .ident
                .to_string();
            assert!(variants.insert(variant), "duplicate undo command pattern");
            let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(name),
                ..
            }) = arm.body.as_ref()
            else {
                panic!("undo command name must be a string literal")
            };
            commands.push(format!("stw {}", name.value()));
        }
        assert!(
            variants.contains("Undo") && variants.contains("Redo"),
            "undo and redo must both be checked"
        );
        commands
    }

    #[test]
    fn stw_hint_literals_parse_with_the_cli() {
        use syn::visit::Visit;
        struct Literals {
            values: Vec<String>,
            numeric: std::collections::BTreeSet<String>,
        }
        fn numeric_type(ty: &syn::Type) -> bool {
            match ty {
                syn::Type::Path(path) => path.path.get_ident().is_some_and(|id| {
                    matches!(
                        id.to_string().as_str(),
                        "usize"
                            | "u8"
                            | "u16"
                            | "u32"
                            | "u64"
                            | "u128"
                            | "isize"
                            | "i8"
                            | "i16"
                            | "i32"
                            | "i64"
                            | "i128"
                    )
                }),
                syn::Type::Reference(reference) => numeric_type(&reference.elem),
                _ => false,
            }
        }
        impl<'ast> Visit<'ast> for Literals {
            fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
                if item.attrs.iter().any(|a| {
                    a.path().is_ident("cfg")
                        && a.parse_args::<syn::Ident>().is_ok_and(|v| v == "test")
                }) {
                    return;
                }
                syn::visit::visit_item_mod(self, item);
            }
            fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
                if item.attrs.iter().any(|a| {
                    a.path().is_ident("test")
                        || (a.path().is_ident("cfg")
                            && a.parse_args::<syn::Ident>().is_ok_and(|v| v == "test"))
                }) {
                    return;
                }
                let old = std::mem::take(&mut self.numeric);
                for arg in &item.sig.inputs {
                    if let syn::FnArg::Typed(arg) = arg {
                        if let syn::Pat::Ident(name) = arg.pat.as_ref() {
                            if numeric_type(&arg.ty) {
                                self.numeric.insert(name.ident.to_string());
                            }
                        }
                    }
                }
                self.visit_block(&item.block);
                self.numeric = old;
            }
            fn visit_block(&mut self, block: &'ast syn::Block) {
                let old = self.numeric.clone();
                syn::visit::visit_block(self, block);
                self.numeric = old;
            }
            fn visit_local(&mut self, local: &'ast syn::Local) {
                if let Some(init) = &local.init {
                    self.visit_expr(&init.expr);
                    if let Some((_, diverge)) = &init.diverge {
                        self.visit_expr(diverge);
                    }
                }
                let (name, typed) = match &local.pat {
                    syn::Pat::Ident(name) => (Some(&name.ident), false),
                    syn::Pat::Type(pat) => match pat.pat.as_ref() {
                        syn::Pat::Ident(name) => (Some(&name.ident), numeric_type(&pat.ty)),
                        _ => (None, false),
                    },
                    _ => (None, false),
                };
                if name.is_none() {
                    self.visit_pat(&local.pat);
                }
                if let Some(name) = name {
                    let name = name.to_string();
                    self.numeric.remove(&name);
                    let integer = local.init.as_ref().is_some_and(|init| {
                        matches!(
                            init.expr.as_ref(),
                            syn::Expr::Lit(syn::ExprLit {
                                lit: syn::Lit::Int(_),
                                ..
                            })
                        )
                    });
                    if typed || integer {
                        self.numeric.insert(name);
                    }
                }
            }
            fn visit_expr_if(&mut self, expr: &'ast syn::ExprIf) {
                let old = self.numeric.clone();
                self.visit_expr(&expr.cond);
                self.visit_block(&expr.then_branch);
                self.numeric = old.clone();
                if let Some((_, otherwise)) = &expr.else_branch {
                    self.visit_expr(otherwise);
                }
                self.numeric = old;
            }
            fn visit_expr_match(&mut self, expr: &'ast syn::ExprMatch) {
                self.visit_expr(&expr.expr);
                let old = self.numeric.clone();
                for arm in &expr.arms {
                    self.numeric = old.clone();
                    self.visit_pat(&arm.pat);
                    if let Some((_, guard)) = &arm.guard {
                        self.visit_expr(guard);
                    }
                    self.visit_expr(&arm.body);
                }
                self.numeric = old;
            }
            fn visit_expr_while(&mut self, expr: &'ast syn::ExprWhile) {
                let old = self.numeric.clone();
                self.visit_expr(&expr.cond);
                self.visit_block(&expr.body);
                self.numeric = old;
            }
            fn visit_expr_for_loop(&mut self, expr: &'ast syn::ExprForLoop) {
                let old = self.numeric.clone();
                self.visit_expr(&expr.expr);
                self.visit_pat(&expr.pat);
                self.visit_block(&expr.body);
                self.numeric = old;
            }
            fn visit_expr_closure(&mut self, expr: &'ast syn::ExprClosure) {
                let old = self.numeric.clone();
                for input in &expr.inputs {
                    self.visit_pat(input);
                }
                self.visit_expr(&expr.body);
                self.numeric = old;
            }
            fn visit_pat_ident(&mut self, pattern: &'ast syn::PatIdent) {
                self.numeric.remove(&pattern.ident.to_string());
                syn::visit::visit_pat_ident(self, pattern);
            }
            fn visit_lit_str(&mut self, lit: &'ast syn::LitStr) {
                self.values.push(lit.value());
            }
            fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
                if let syn::Expr::Path(path) = call.func.as_ref() {
                    let names: Vec<_> = path
                        .path
                        .segments
                        .iter()
                        .map(|s| s.ident.to_string())
                        .collect();
                    if (names.ends_with(&["Refusal".into(), "new".into()])
                        || names.ends_with(&["Refusal".into(), "usage".into()]))
                        && call.args.len() == 3
                    {
                        self.visit_expr(&call.args[0]);
                        self.visit_expr(&call.args[2]);
                        return;
                    }
                }
                syn::visit::visit_expr_call(self, call);
            }
            fn visit_macro(&mut self, mac: &'ast syn::Macro) {
                if mac.path.is_ident("format") {
                    use syn::parse::Parser;
                    let parser =
                        syn::punctuated::Punctuated::<syn::Expr, syn::Token![,]>::parse_terminated;
                    if let Ok(args) = parser.parse2(mac.tokens.clone()) {
                        if let Some(syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Str(fmt),
                            ..
                        })) = args.first()
                        {
                            let mut source = fmt.value();
                            for name in &self.numeric {
                                source = source.replace(&format!("{{{name}}}"), "1");
                            }
                            if args.len() == 2 {
                                let number = match &args[1] {
                                    syn::Expr::Lit(syn::ExprLit {
                                        lit: syn::Lit::Int(number),
                                        ..
                                    }) => Some(number.base10_digits().to_owned()),
                                    syn::Expr::Path(path)
                                        if path.path.get_ident().is_some_and(|id| {
                                            self.numeric.contains(&id.to_string())
                                        }) =>
                                    {
                                        Some("1".to_owned())
                                    }
                                    _ => None,
                                };
                                if let Some(number) = number {
                                    source = source.replacen("{}", &number, 1);
                                }
                            }
                            self.values.push(source);
                            for arg in args.iter().skip(1) {
                                self.visit_expr(arg);
                            }
                            return;
                        }
                    }
                }
                fn tokens(stream: proc_macro2::TokenStream, out: &mut Vec<String>) {
                    for token in stream {
                        match token {
                            proc_macro2::TokenTree::Group(group) => tokens(group.stream(), out),
                            proc_macro2::TokenTree::Literal(lit) => {
                                if let Ok(value) = syn::parse_str::<syn::LitStr>(&lit.to_string()) {
                                    out.push(value.value());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                tokens(mac.tokens.clone(), &mut self.values);
            }
        }
        // Numeric substitutions follow the binding in the producing function, not another function's name.
        let sample = syn::parse_file(
            r#"
            fn typed(n: usize, count: usize) {
                let _ = format!("stw data read decisions D-1 --event {count}");
                let _ = format!("stw data read decisions D-1 --event {}", n);
            }
            fn other() {
                let n = "bogus";
                let _ = format!("stw data read decisions D-1 --event {n}");
            }
            fn shadow(n: usize) {
                let n = "bogus";
                let _ = format!("stw data read decisions D-1 --event {n}");
            }
            fn destructure(n: usize) {
                if let Some(n) = Some("bogus") {
                    let _ = format!("stw data read decisions D-1 --event {n}");
                }
                let _ = format!("stw data read decisions D-1 --event {n}");
            }
            fn diagnostic() {
                Refusal::usage("usage", format!("stw diagnostic"), "stw data --help");
            }
        "#,
        )
        .unwrap();
        let mut sample_values = Literals {
            values: Vec::new(),
            numeric: Default::default(),
        };
        sample_values.visit_file(&sample);
        assert_eq!(
            sample_values
                .values
                .iter()
                .filter(|s| s.as_str() == "stw data read decisions D-1 --event 1")
                .count(),
            3
        );
        assert_eq!(
            sample_values
                .values
                .iter()
                .filter(|s| s.as_str() == "stw data read decisions D-1 --event {n}")
                .count(),
            3
        );
        assert!(!sample_values.values.iter().any(|s| s == "stw diagnostic"));
        assert!(sample_values.values.iter().any(|s| s == "stw data --help"));
        fn scan(path: &std::path::Path, files: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(path).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    scan(&p, files);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    files.push(p);
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        scan(&root, &mut files);
        files.retain(|path| !path.ends_with("codes.rs"));
        let mut bad = Vec::new();
        let mut checked = 0;
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            let syntax =
                syn::parse_file(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let mut literals = Literals {
                values: Vec::new(),
                numeric: Default::default(),
            };
            literals.visit_file(&syntax);
            for s in literals.values {
                if !s.starts_with("stw ") {
                    continue;
                }
                // Reflog messages, diagnostics and labels are not command hints.
                let non_command = (path.ends_with("conflict_records.rs")
                    && matches!(s.as_str(), "stw conflict event\n" | "stw conflict pins\n"))
                    || (path.ends_with("restack_apply.rs") && s == "stw restack record\n")
                    || (path.ends_with("data_cmd.rs")
                        && s == "stw data push was removed. Use stw push --data")
                    || (path.ends_with("restack_plan.rs") && s == "stw plan")
                    || (path.ends_with("carryover.rs") && s.starts_with("stw review carry-over,"))
                    || (path.ends_with("restack_apply.rs")
                        && matches!(
                            s.as_str(),
                            "stw restack backup"
                                | "stw restack retained undo target"
                                | "stw restack prepare"
                                | "stw restack apply"
                                | "stw restack undo"
                        ))
                    || (path.ends_with("journal.rs") && s == "stw journal hold")
                    || (path.ends_with("oplog/undo.rs") && s == "stw oplog undo")
                    || (path.ends_with("sync/journal.rs") && s == "stw sync {run}")
                    || (path.ends_with("output.rs") && s == "stw {}")
                    || (path.ends_with("git_runner.rs") && s.starts_with("stw needs Git "))
                    || (path.ends_with("oplog/timeline.rs")
                        && s.starts_with("stw oplog timeline  git-dir="))
                    || (path.ends_with("cli/watch.rs") && s.starts_with("stw watch:"))
                    || (path.ends_with("watch/command.rs") && s.starts_with("stw watch:"))
                    || (path.ends_with("cli/absorb.rs") && s.starts_with("stw absorb:"))
                    || (path.ends_with("worktree.rs")
                        && s.starts_with("stw worktree ")
                        && s.contains(':'))
                    || (path.ends_with("prove.rs")
                        && s.starts_with("stw prove ")
                        && s.contains(" -> "));
                if non_command {
                    continue;
                }
                if s.contains('\n') {
                    bad.push(format!("{}: multiline command hint", path.display()));
                    continue;
                }
                checked += 1;
                if path.ends_with("undo.rs") && s == "stw {}" {
                    for command in undo_command_examples(&syntax) {
                        if !next_command_parses(&command) {
                            bad.push(format!("{}: {command}", path.display()));
                        }
                    }
                    continue;
                }
                // resolve::require_free appends a Change ID to this prefix.
                let s = if path.ends_with("resolve.rs") && s == "stw change resolve" {
                    format!("{s} CHANGE")
                } else {
                    s
                };
                let mut normalized = String::new();
                let mut chars = s.chars();
                while let Some(c) = chars.next() {
                    if c == '{' {
                        let adjacent = normalized
                            .chars()
                            .last()
                            .is_some_and(|c| !c.is_whitespace() && c != '\'' && c != '"');
                        for ch in chars.by_ref() {
                            if ch == '}' {
                                break;
                            }
                        }
                        if !adjacent {
                            normalized.push_str("TEST");
                        }
                    } else {
                        normalized.push(c);
                    }
                }
                // PR and patch-set numbers are parsed as integers; format slots need numeric examples.
                normalized = normalized
                    .replace("--pr N", "--pr 1")
                    .replace("--pr TEST", "--pr 1")
                    .replace("--ps TEST", "--ps 1");
                if !next_command_parses(&normalized) {
                    bad.push(format!("{}: {}", path.display(), normalized));
                }
            }
        }
        assert!(checked > 0, "no command hints were inspected");
        assert!(bad.is_empty(), "invalid command hints:\n{}", bad.join("\n"));
    }

    #[test]
    fn undo_examples_follow_the_name_producer() {
        let source = r#"impl Cmd { fn name(self) -> &'static str { match self { Cmd::Undo => "undo", Cmd::Redo => "removed-subcommand" } } }"#;
        let syntax = syn::parse_file(source).unwrap();
        let examples = undo_command_examples(&syntax);
        assert_eq!(examples, ["stw undo", "stw removed-subcommand"]);
        assert!(!next_command_parses(&examples[1]));
    }

    #[test]
    fn recognizes_commands_and_rejects_a_removed_subcommand() {
        assert!(next_command_parses("stw review status CHANGE"));
        assert!(next_command_parses(
            "stw review start CHANGE --ps 1 --base REV"
        ));
        assert!(!next_command_parses(
            "stw review start CHANGE --ps invalid --base REV"
        ));
        assert!(next_command_parses("stw change start --name ''"));
        assert!(next_command_parses(
            "stw change start --name \"what changes\""
        ));
        assert!(!next_command_parses("stw change start --name \"unfinished"));
        assert!(!next_command_parses("stw review removed-subcommand CHANGE"));
    }
}

#[cfg(test)]
mod documentation_review_examples {
    use clap::Parser;

    #[test]
    fn review_resolution_examples_are_complete_command_lines() {
        let text = include_str!("../docs/working-model.md");
        let examples: Vec<_> = text
            .lines()
            .filter(|line| line.starts_with("stw review resolve FINDING "))
            .collect();
        assert_eq!(examples.len(), 2);
        for example in examples {
            assert!(
                super::Cli::try_parse_from(example.split_whitespace()).is_ok(),
                "{example}"
            );
        }
        assert!(super::Cli::try_parse_from([
            "stw",
            "review",
            "resolve",
            "FINDING",
            "--head",
            "SHA",
            "--resolved"
        ])
        .is_err());
    }
}
