//! Track, forget, remove, rename and copy files and show worktree status.

use std::path::PathBuf;

use stw_model::{Envelope, Outcome};

use crate::error::exit;
use crate::record::domain::{self, Action, Blocked, Failure, Plan, Step};
use crate::record::git::{self, GitFiles};

#[derive(clap::Args)]
pub(super) struct FileArgs {
    /// Files, relative to the current directory
    #[arg(required = true, value_name = "FILE")]
    paths: Vec<String>,
    /// Show what would happen and write nothing
    #[arg(long)]
    dry_run: bool,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args)]
pub(super) struct RemoveArgs {
    #[command(flatten)]
    files: FileArgs,
    /// The files are already missing: register their removal
    #[arg(long)]
    after: bool,
}

struct Refused {
    code: String,
    message: String,
    next: String,
    exit: u8,
}

fn refuse(code: &str, message: impl Into<String>, next: impl Into<String>) -> Refused {
    Refused {
        code: code.into(),
        message: message.into(),
        next: next.into(),
        exit: exit::USAGE,
    }
}

/// `path` from the root of the worktree, as typed from `from` below it, ready for a shell.
fn typed(from: &std::path::Path, path: &str) -> String {
    let parts: Vec<_> = from.iter().collect();
    let target: Vec<_> = std::path::Path::new(path).iter().collect();
    let common = parts
        .iter()
        .zip(&target)
        .take_while(|(a, b)| a == b)
        .count();
    let mut shown = PathBuf::new();
    shown.extend(std::iter::repeat_n("..", parts.len() - common));
    shown.extend(&target[common..]);
    crate::change::quoted(&shown.to_string_lossy())
}

fn blocked(why: Blocked, path: &str, shown: &str) -> Refused {
    let mut r = match why {
        Blocked::Absent => refuse("not-tracked", "there is no such file", "git status -- {}"),
        Blocked::Unresolved => refuse(
            "unresolved-path",
            "has an unresolved conflict",
            "git status -- {}",
        ),
        Blocked::Folder => refuse(
            "file-required",
            "is a directory or submodule; name files",
            "git status -- {}",
        ),
        Blocked::Missing => refuse(
            "missing-paths",
            "is missing; stw rm --after registers its removal",
            "stw rm --after -- {}",
        ),
        Blocked::Present => refuse(
            "file-present",
            "still exists; leave out --after to delete it",
            "stw rm -- {}",
        ),
        Blocked::Ignored => refuse(
            "ignored-path",
            "is ignored; change the ignore rule to track it",
            "git check-ignore -v -- {}",
        ),
        Blocked::NotTracked => refuse("not-tracked", "is not tracked", "git status -- {}"),
        Blocked::Staged => refuse(
            "staged-changes",
            "has staged contents that would be lost",
            "git diff --cached -- {}",
        ),
        Blocked::Edited => refuse(
            "uncommitted-work",
            "has edits that no commit holds; stw forget keeps the file",
            "git diff -- {}",
        ),
        Blocked::OnlyAdded => refuse(
            "only-added",
            "was never committed; stw forget stops tracking it and keeps the file",
            "stw forget -- {}",
        ),
    };
    r.message = format!("{path} {}", r.message);
    r.next = r.next.replace("{}", shown);
    r
}

fn execute(action: Action, args: &FileArgs) -> Result<Plan, Refused> {
    let cwd = std::env::current_dir()
        .and_then(|cwd| cwd.canonicalize())
        .map_err(|e| refuse("file-required", e.to_string(), "stw --help"))?;
    let checkout = git::Checkout::open(&cwd, !args.dry_run, None)
        .map_err(|err| refuse("file-required", err.to_string(), "git status"))?;
    let top = checkout.top.clone();
    let paths = args
        .paths
        .iter()
        .map(|arg| {
            git::inside(&top, &cwd, arg).ok_or_else(|| {
                refuse(
                    "file-required",
                    format!("{arg} is not a file inside this worktree"),
                    "git status",
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let top_of_worktree = top.clone();
    let mut store = GitFiles::new(top);
    domain::run(&mut store, action, &paths, args.dry_run).map_err(|failure| match failure {
        Failure::Blocked(why, path) => {
            let from = cwd.strip_prefix(&top_of_worktree).unwrap_or(&cwd);
            blocked(why, &path, &typed(from, &path))
        }
        Failure::Store(e) => Refused {
            code: "failed".into(),
            message: e.to_string(),
            next: "git status".into(),
            exit: exit::FAILED,
        },
    })
}

fn said(action: Action, path: &str, step: Option<Step>, dry_run: bool) -> String {
    let would = if dry_run { "would " } else { "" };
    match step {
        None => format!("{path}: nothing to do"),
        Some(Step::Intent) => {
            format!("{would}track {path}; its contents are read at commit")
        }
        Some(Step::Restore) => format!("{would}track {path} again"),
        Some(Step::Untrack) if matches!(action, Action::Remove { .. }) => {
            format!("{would}register the removal of {path}")
        }
        Some(Step::Untrack) => format!(
            "{would}stop tracking {path}; the file, if present, stays. A recorded file leaves with the \
             next commit and is untracked from then on: ignore it, or commit with --tracked."
        ),
        Some(Step::Delete) => {
            format!("{would}delete {path}; the next commit records the removal")
        }
    }
}

pub(super) fn add(args: FileArgs) -> crate::error::Result<u8> {
    Ok(report("add", Action::Add, args))
}

pub(super) fn forget(args: FileArgs) -> crate::error::Result<u8> {
    Ok(report("forget", Action::Forget, args))
}

pub(super) fn remove(args: RemoveArgs) -> crate::error::Result<u8> {
    let action = Action::Remove { after: args.after };
    Ok(report("remove", action, args.files))
}

fn report(command: &str, action: Action, args: FileArgs) -> u8 {
    let result = execute(action, &args);
    let mut doc = Envelope::<serde_json::Value> {
        schema_version: 5,
        command: command.into(),
        outcome: if args.dry_run {
            Outcome::Planned
        } else {
            Outcome::Done
        },
        data: None,
        writes: vec![],
        operation: None,
        next: vec![],
        notices: vec![],
        error: None,
    };
    let status = match result {
        Ok(plan) => {
            if !args.dry_run {
                if plan.iter().any(|(_, step)| step.is_some()) {
                    doc.writes.push("index".into());
                }
                if plan.iter().any(|(_, step)| *step == Some(Step::Delete)) {
                    doc.writes.push("worktree".into());
                }
            }
            if !args.json {
                for (path, step) in &plan {
                    println!("{}", said(action, path, *step, args.dry_run));
                }
            }
            let items: Vec<_> = plan
                .iter()
                .map(|(path, step)| {
                    serde_json::json!({
                        "path": path,
                        "step": step.map(|s| format!("{s:?}").to_lowercase()),
                    })
                })
                .collect();
            doc.data = Some(serde_json::json!({ "items": items }));
            exit::OK
        }
        Err(r) => {
            eprintln!("stw: {}; try `{}`", r.message, r.next);
            doc.outcome = if r.exit == exit::USAGE {
                Outcome::Refused
            } else {
                Outcome::Failed
            };
            doc.error = Some(stw_model::Error {
                code: r.code,
                message: r.message,
                repo: None,
                next: vec![stw_model::Next {
                    command: r.next,
                    why: "see the state of the file".into(),
                }],
            });
            r.exit
        }
    };
    if args.json {
        crate::output::print_report(&doc);
    }
    status
}

#[derive(clap::Args)]
pub(super) struct Pair {
    /// Source file, relative to the current directory
    source: String,
    /// New file, relative to the current directory
    destination: String,
    /// List the paths and write nothing
    #[arg(long)]
    dry_run: bool,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
}

pub(super) fn pair(args: Pair, moving: bool) -> crate::error::Result<u8> {
    let command = if moving { "rename" } else { "copy" };
    report_failure(
        command,
        args.json,
        transfer(args, moving, command),
        Default::default(),
    )
}

fn transfer(args: Pair, moving: bool, command: &str) -> crate::error::Result<u8> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let checkout = git::Checkout::open(&cwd, !args.dry_run, None)?;
    let inside = |name: &str| {
        git::inside(&checkout.top, &cwd, name).ok_or_else(|| {
            crate::error::Error::usage(format!("{name} is not a file inside this worktree"))
        })
    };
    let from = inside(&args.source)?;
    let to = inside(&args.destination)?;
    git::transfer(&checkout.top, &from, &to, moving, args.dry_run)?;
    let data = serde_json::json!({"source":from,"destination":to});
    let writes = if args.dry_run {
        vec![]
    } else {
        vec!["index".to_owned(), "worktree".to_owned()]
    };
    if args.json {
        crate::output::print_report(&Envelope {
            schema_version: 5,
            command: command.into(),
            outcome: if args.dry_run {
                Outcome::Planned
            } else {
                Outcome::Done
            },
            data: Some(data),
            writes,
            operation: None,
            next: vec![],
            notices: vec![],
            error: None,
        });
    } else {
        let prefix = if args.dry_run { "would " } else { "" };
        println!("{prefix}{command} {} -> {}", args.source, args.destination);
    }
    Ok(exit::OK)
}

pub(super) fn status(json: bool, long: bool) -> crate::error::Result<u8> {
    use crate::record::domain::FileStore;
    // Reading file changes needs neither a Task lease nor journal recovery.
    let top = crate::repo::discover::discover(&std::env::current_dir()?)
        .and_then(|repo| repo.workdir().map(std::path::Path::to_owned))
        .ok_or_else(|| crate::error::Error::usage("expected a Git worktree"))?
        .canonicalize()?;
    let files = GitFiles::new(top.clone()).changes(&[])?;
    let mut data = serde_json::json!({});
    let next = super::status_cmd::local::describe(&top, &files, json, long, &mut data)?;
    let mut items = Vec::new();
    for file in files {
        let kind = domain::status(&file);
        let path = git::shown(&file.path);
        if !json {
            println!("{kind} {}", crate::status::escape_for_text(&path));
        }
        items.push(serde_json::json!({"path":path,"status":kind}));
    }
    if json {
        data["files"] = items.into();
        crate::output::print_report(&Envelope {
            schema_version: 5,
            command: "status".into(),
            outcome: Outcome::Shown,
            data: Some(data),
            writes: vec![],
            operation: None,
            next: next.into_iter().collect(),
            notices: vec![],
            error: None,
        });
    }
    Ok(exit::OK)
}

/// Even an early refusal has one machine-readable response.
pub(super) fn report_failure(
    command: &str,
    json: bool,
    result: crate::error::Result<u8>,
    progress: crate::record::copy::Progress,
) -> crate::error::Result<u8> {
    match result {
        Err(err) if json => {
            let code = err.exit_code();
            let refused = code == exit::USAGE;
            crate::output::print_report(&Envelope::<serde_json::Value> {
                schema_version: 5,
                command: command.into(),
                outcome: if refused {
                    Outcome::Refused
                } else {
                    Outcome::Failed
                },
                data: None,
                writes: progress.writes,
                operation: progress.operation.map(stw_model::OperationId),
                next: vec![],
                notices: vec![],
                error: Some(stw_model::Error {
                    code: if refused { "usage" } else { "failed" }.into(),
                    message: err.to_string(),
                    repo: None,
                    next: vec![],
                }),
            });
            Ok(code)
        }
        result => result,
    }
}
