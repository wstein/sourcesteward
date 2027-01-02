//! Plan and start Tasks on registered Streams.
pub(crate) mod changes;
pub(crate) mod checkout;
pub(crate) mod domain;
pub(crate) mod inspect;
pub(crate) mod links;
pub(crate) mod revision;
pub(crate) mod work;
use crate::error::{Error, Result};
use crate::status::escape_for_text;
use crate::task_storage::{store, Entry, Lifecycle, Task, WorkItemRef};
use serde_json::json;

#[derive(clap::Args)]
pub(crate) struct LandArgs {
    pub id: String,
    /// A command that must pass on the exact commit before it lands; repeat it for more. Without one, no check runs.
    #[arg(long = "check", value_name = "CMD")]
    pub checks: Vec<String>,
    /// Only look whether the Task could land; write nothing and run no check.
    #[arg(long)]
    pub dry_run: bool,
    /// Print a machine-readable result.
    #[arg(long)]
    pub json: bool,
}

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    /// List Tasks in this repository without changing it.
    List {
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Show one Task by full or unique abbreviated ID.
    Show {
        id: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Finish the Task in this worktree without landing it.
    Finish {
        /// Finish intentionally without new Records.
        #[arg(long)]
        no_change: bool,
        /// Save the finished state as a Revision.
        #[arg(long)]
        save: bool,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Save a finished Task as a reviewable Revision.
    Save {
        id: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Take over a running or finished Task of another author.
    ///
    /// The Task, its Records, its checkout and its uncommitted changes stay; the earlier author cannot change its
    /// Records or reopen it any more and stays listed as a contributor. Open a finished Task again with
    /// `stw task reopen` afterwards.
    Take {
        id: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Give up a Task without losing any of it.
    ///
    /// Only whoever holds the Task can; a planned Task has no holder. Records, saved Revisions, findings, the
    /// checkout and its uncommitted changes stay. `stw task reopen` takes the work up again. A landed Task stays as
    /// it is.
    Abandon {
        id: String,
        /// Why, shown by `stw task show`.
        #[arg(long)]
        reason: Option<String>,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Open a finished or abandoned Task again for rework, in the checkout it had.
    ///
    /// Only the author can, or whoever took the Task over with `stw task take`, and only until every Record is on the Stream. Records, saved Revisions and
    /// the files of the checkout stay as they are. Finish the Task again when the rework is done; a saved Revision is
    /// never changed and a new state is not reviewed by itself.
    Reopen {
        id: String,
        /// Check and say what would happen; write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Fast-forward the Stream of a finished and saved Task to its Records.
    ///
    /// This version does not yet use the reviews of a Task Revision, so it refuses every Task for lack of an approval.
    /// With a remote the Stream lands there, by a push; the local branch follows. A check runs with /bin/sh in a temporary checkout of the commit.
    Land(LandArgs),
    /// Claim a planned Task and check out its current Stream tip in a new detached worktree.
    ///
    /// New worktrees use .worktrees/REPOSITORY/ here or in the outermost superproject for submodules. An independent nested clone uses its own .worktrees/.
    /// Set STW_TASK_WORKTREES to an absolute parent. Inside a checkout, stw adds a repository folder there.
    /// A submodule gets a suffix when repository names coincide. Adding or removing a namesake can change the folder for new Tasks.
    /// Independent repositories with the same name can share a configured folder. Each Task has a unique directory.
    Start {
        id: String,
        #[arg(long)]
        json: bool,
    },
    /// Link or unlink the work items of a Task.
    Link {
        #[command(subcommand)]
        action: links::LinkAction,
    },
    /// Show the work items of a Task.
    Links {
        /// The full Task ID.
        id: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Change the title of a Task. Its ID, Records, Revisions and claim stay.
    Set {
        /// The full Task ID.
        id: String,
        /// The new title.
        #[arg(long)]
        title: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Plan a Task and print its ID.
    Create {
        /// Check out the Task immediately and claim it as the caller.
        #[arg(long)]
        start: bool,
        title: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
        /// Registered Stream name. Defaults to the repository's configured or only Stream.
        #[arg(long)]
        into: Option<String>,
        /// A work item the Task works on, such as WI-0007; repeat for more.
        #[arg(long, value_name = "WI")]
        wi: Vec<String>,
    },
}

pub(crate) fn run(action: Action) -> Result<u8> {
    match &action {
        Action::List { json } => return inspect::run(None, *json),
        Action::Show { id, json } => return inspect::run(Some(id), *json),
        Action::Land(args) => return land(args),
        Action::Links { id, json } => return links::list(id, *json),
        Action::Set { id, title, json } => return links::set(id, title, *json),
        _ => {}
    }
    if let Action::Finish {
        no_change,
        save,
        json,
    } = &action
    {
        let finished = crate::change::native_task::finish(&std::env::current_dir()?, *no_change);
        let result = finished.and_then(|id| {
            if *save {
                store::save::save(&id).map_err(|e| {
                    Error::preflight(format!(
                        "Task {id} finished; save failed: {e}; retry stw task save {id}"
                    ))
                })
            } else {
                Ok(id)
            }
        });
        if !json {
            println!("{}", result?);
            return Ok(0);
        }
        return report("task finish", result.map(|value| json!({"result":value})));
    }
    if let Action::Save { id, json } = &action {
        let saved = store::save::save(id);
        if !json {
            println!("{}", saved?);
            return Ok(0);
        }
        return report(
            "task save",
            saved.map(|revision| json!({"revision":revision})),
        );
    }
    if let Action::Abandon { id, reason, json } = &action {
        return abandon(id, reason.as_deref(), *json);
    }
    if let Action::Take { id, json } = &action {
        return take(id, *json);
    }
    if let Action::Reopen { id, dry_run, json } = &action {
        return reopen(id, *dry_run, *json);
    }
    if let Action::Link { action } = action {
        return links::link(action);
    }
    let (command, json, result) = match action {
        Action::List { .. }
        | Action::Show { .. }
        | Action::Land(_)
        | Action::Save { .. }
        | Action::Finish { .. }
        | Action::Reopen { .. }
        | Action::Take { .. }
        | Action::Abandon { .. }
        | Action::Link { .. }
        | Action::Links { .. }
        | Action::Set { .. } => {
            unreachable!()
        }
        Action::Start { id, json } => ("task start", json, store::start::start(&id)),
        Action::Create {
            title,
            into,
            json,
            start,
            wi,
        } => {
            let planned =
                links::items(&wi).and_then(|items| create(&title, into.as_deref(), items));
            if !start {
                if !json {
                    println!("{}", planned?);
                    return Ok(0);
                }
                return report("task create", planned.map(|id| json!({"id":id})));
            }
            (
                "task create",
                json,
                planned.and_then(|id| {
                    store::start::start(&id).map_err(|e| {
                        Error::preflight(format!(
                            "Task {id} planned; retry stw task start {id}: {e}"
                        ))
                    })
                }),
            )
        }
    };
    if !json {
        let started = result?;
        for warning in &started.warnings {
            eprintln!("warning: {}", crate::status::escape_for_text(warning));
        }
        println!("{}  {}", started.id, started.worktree);
        return Ok(0);
    }
    report(
        command,
        result
            .map(|s| json!({"id":s.id,"worktree":s.worktree,"base":s.base,"warnings":s.warnings})),
    )
}

fn abandon(id: &str, reason: Option<&str>, json: bool) -> Result<u8> {
    let abandoned =
        crate::change::native_task::abandon::abandon(&std::env::current_dir()?, id, reason);
    if !json {
        let done = abandoned?;
        for note in &done.notes {
            eprintln!("note: {note}");
        }
        let said = if done.already {
            "already abandoned"
        } else {
            "abandoned"
        };
        println!("{said} {id}");
        return Ok(0);
    }
    report(
        "task abandon",
        abandoned.map(|done| {
            let outcome = if done.already {
                "already-abandoned"
            } else {
                "abandoned"
            };
            json!({"outcome":outcome,"id":id,"was":done.was.name(),"head":done.head.map(|id| id.to_string()),"worktree":done.worktree,"notes":done.notes})
        }),
    )
}

fn take(id: &str, json: bool) -> Result<u8> {
    let taken = crate::change::native_task::take::take(&std::env::current_dir()?, id);
    if !json {
        let done = taken?;
        for note in &done.notes {
            eprintln!("note: {note}");
        }
        let said = match &done.from {
            Some(from) => format!("taken over {id} from {}", escape_for_text(from)),
            None => format!("already yours {id}"),
        };
        match &done.worktree {
            Some(worktree) => println!("{said}  {}", worktree.display()),
            None => println!("{said}"),
        }
        return Ok(0);
    }
    report(
        "task take",
        taken.map(|done| {
            let outcome = if done.from.is_some() {
                "taken"
            } else {
                "already-yours"
            };
            let state = if done.running { "in-work" } else { "finished" };
            json!({"outcome":outcome,"id":id,"from":done.from,"holder":done.holder,"task_state":state,"worktree":done.worktree,"notes":done.notes})
        }),
    )
}

fn reopen(id: &str, dry_run: bool, json: bool) -> Result<u8> {
    let reopened =
        crate::change::native_task::reopen::reopen(&std::env::current_dir()?, id, dry_run);
    if !json {
        let done = reopened?;
        for note in &done.notes {
            eprintln!("note: {note}");
        }
        let said = done.outcome.replace('-', " ");
        match &done.worktree {
            Some(worktree) => println!("{said} {id}  {}", worktree.display()),
            None => println!("{said} {id}"),
        }
        return Ok(0);
    }
    report(
        "task reopen",
        reopened.map(|done| {
            json!({"outcome":done.outcome,"id":id,"worktree":done.worktree,"head":done.head.map(|id| id.to_string()),"notes":done.notes})
        }),
    )
}

pub(crate) fn land(args: &LandArgs) -> Result<u8> {
    let landed = store::land::land(
        &args.id,
        &store::land::Options {
            dry_run: args.dry_run,
            checks: args.checks.clone(),
        },
    );
    if args.json {
        return report(
            "task land",
            landed.map(|outcome| {
                json!({
                    "outcome": if args.dry_run { "would-land" } else { "landed" },
                    "task": outcome.task,
                    "revision": outcome.revision,
                    "stream": outcome.branch,
                    "remote": outcome.remote,
                    "old": outcome.old,
                    "new": outcome.new,
                    "records": outcome.records,
                    "checks": outcome.checks,
                    "resumed": outcome.resumed,
                    "warnings": outcome.warnings,
                })
            }),
        );
    }
    let outcome = landed?;
    for warning in &outcome.warnings {
        eprintln!("warning: {warning}");
    }
    let stream = outcome
        .branch
        .strip_prefix("refs/heads/")
        .unwrap_or(&outcome.branch);
    let stream = match &outcome.remote {
        Some(remote) => format!("{stream} of {remote}"),
        None => stream.to_owned(),
    };
    let what = match (args.dry_run, outcome.resumed) {
        (true, false) => "would land",
        (true, true) => "would conclude the interrupted landing of",
        (false, false) => "landed",
        (false, true) => "concluded the interrupted landing of",
    };
    println!(
        "{what} {}/{} on {stream}: {}..{}, Records: {}",
        outcome.task,
        outcome.revision,
        outcome.old,
        outcome.new,
        outcome.records.len()
    );
    match (args.dry_run, outcome.checks.len()) {
        (true, _) => println!("checks: a preview runs none"),
        (false, 0) => println!("checks: no check was run"),
        (false, passed) => println!("checks: {passed} passed"),
    }
    Ok(0)
}

pub(crate) fn init(stream: Option<&str>, json: bool) -> Result<u8> {
    let registration = store::init(stream);
    if !json {
        let r = registration?;
        for warning in &r.warnings {
            eprintln!("warning: {warning}");
        }
        println!("{}  default Stream: {}", r.id, r.stream);
        return Ok(0);
    }
    report(
        "init",
        registration.map(|r| json!({"id":r.id,"stream":r.stream,"warnings":r.warnings})),
    )
}

fn report(command: &str, result: Result<serde_json::Value>) -> Result<u8> {
    let (doc, code) = match result {
        Ok(mut doc) => {
            doc["schema_version"] = json!(1);
            doc["command"] = json!(command);
            (doc, 0)
        }
        Err(e) => (
            json!({"schema_version":1,"command":command,"outcome":if e.exit_code()==1 {"failed"}else{"refused"},"blocker":e.to_string()}),
            e.exit_code(),
        ),
    };
    crate::output::print_json(&doc);
    Ok(code)
}

fn create(input: &str, into: Option<&str>, items: Vec<WorkItemRef>) -> Result<String> {
    let title = domain::title(input).map_err(Error::preflight)?;
    store::add_task(|id, state| {
        let streams = state
            .streams
            .iter()
            .map(|stream| (stream.name.as_str(), stream.id))
            .collect::<Vec<_>>();
        let target =
            domain::choose(&streams, into, state.default_stream).map_err(Error::preflight)?;
        Ok(Entry::Task(Task {
            id,
            title: title.into(),
            lifecycle: Lifecycle::Open,
            target,
            items: items.clone(),
            base: None,
            records: None,
            predecessor: None,
        }))
    })
}
