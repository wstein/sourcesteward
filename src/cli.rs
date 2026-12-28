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

#[path = "cli/add.rs"]
mod add_cmd;
use add_cmd::*;

#[path = "cli/inspect.rs"]
mod inspect_cmd;
use inspect_cmd::*;

#[path = "cli/topic.rs"]
mod topic_cmd;
use topic_cmd::*;

pub use status_cmd::{parse_timeout, MAX_TIMEOUT, MIN_TIMEOUT};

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
    /// Update existing workspace submodules
    #[command(subcommand)]
    Repo(repo_cmd::Action),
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
            ExitCode::from(if e.kind() == Kind::Usage {
                exit::USAGE
            } else {
                exit::FAILED
            })
        }
    }
}

/// The `stw` command as a user types it, for the version error of the git runner (`stw needs Git 2.41 or newer for
/// review carry-over (found 2.40.1)`). A fixed string per command; no argument text.
fn git_command_label(command: &Command) -> &'static str {
    match command {
        Command::Status(a) if a.fetch => "status --fetch",
        Command::Status(_) => "status",
        Command::Repo(_) => "repo bump",
        Command::Add(_) => "add",
        Command::Worktree { .. } => "worktree",
        Command::Change(_) => "change",
        Command::Edits(_) => "edits",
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
        Command::Status(a) => run_status(a),
        Command::ReadyCheck(a) => run_ready_check(a),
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
        Command::Add(a) => run_add(a),
        Command::Worktree { command } => crate::worktree::run(command),
        Command::Undo(args) => Ok(crate::undo::run(args, |root, name| {
            Ok(selected_repo(root, Some(name))?.path)
        })),
        Command::Redo(args) => Ok(crate::undo::run_redo(args, |root, name| {
            Ok(selected_repo(root, Some(name))?.path)
        })),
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

/// One invocation can save several Changes, including implicit saves before review.
/// The explicit review identity also applies to the save that precedes the request.
pub(crate) static CHANGE_COMMAND: std::sync::OnceLock<(String, Option<String>)> =
    std::sync::OnceLock::new();
