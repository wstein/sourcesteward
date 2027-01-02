//! Commands under `stw record`.
use std::io::Read;
use std::path::PathBuf;

use crate::change::record_store::{self, Ask};
use crate::error::{Error, Result};
use crate::record::git;
use crate::record::publish::Refusal;

pub(super) const AMEND_HELP: &str =
    "Without -m or -F the message stays. To change only the message, use stw reword in a Task or stw change rewrite reword in a Change.";

pub(super) const REWORD_HELP: &str = "The content stays. The pre-commit hook runs twice: first alone, then as part of git commit. A hook that would change the content is refused, and what it staged is kept in a copy of the index. If it changes the content only the second time, HEAD is moved back after hooks such as post-commit saw the new commit.";

#[derive(clap::Subcommand)]
pub(super) enum RecordAction {
    /// Copy a Record to the active Task, or leave its changes editable
    #[command(after_help = super::EXIT_CODES)]
    Copy(CopyArgs),
    /// Show a Record by its OID
    #[command(after_help = super::EXIT_CODES)]
    Show(ShowArgs),
    /// Changes the Task: commit the current contents of its tracked files
    #[command(after_help = super::EXIT_CODES)]
    Commit(CommitArgs),
    /// Changes the Task: replace your own head commit; without -m or -F its message stays
    #[command(before_help = AMEND_HELP, after_help = super::EXIT_CODES)]
    Amend(CommitArgs),
    /// Changes the Task: replace only the last own Record's message
    #[command(before_help = REWORD_HELP, after_help = super::EXIT_CODES)]
    Reword(RewordArgs),
}

#[derive(clap::Args)]
pub(super) struct RewordArgs {
    /// Optional guard: this must name the last own Record
    #[arg(default_value = "HEAD")]
    oid: String,
    /// Message; repeat for further paragraphs
    #[arg(short, long, value_name = "TEXT")]
    message: Vec<String>,
    /// Read the message from a file, "-" for standard input
    #[arg(short = 'F', long, value_name = "PATH", conflicts_with = "message")]
    message_file: Option<PathBuf>,
    /// Preview without writing
    #[arg(long)]
    dry_run: bool,
    /// Refuse if the plan changed since preview
    #[arg(long, value_name = "SUM", conflicts_with = "dry_run")]
    plan_sum: Option<String>,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
}

#[derive(clap::Args)]
pub(super) struct ShowArgs {
    /// Record OID, full or a unique prefix
    oid: String,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
}

pub(super) fn show(args: ShowArgs) -> Result<u8> {
    let result = crate::record::show::read(&args.oid);
    if args.json {
        use stw_model::{Envelope, Outcome};
        let (status, outcome, error) = match &result {
            Ok(_) => (0, Outcome::Shown, None),
            Err(e) => {
                let status = e.exit_code();
                let (outcome, code) = if status == crate::error::exit::USAGE {
                    (Outcome::Refused, "usage")
                } else {
                    (Outcome::Failed, "read-failed")
                };
                let error = stw_model::Error {
                    code: code.into(),
                    message: e.to_string(),
                    repo: None,
                    next: vec![],
                };
                (status, outcome, Some(error))
            }
        };
        crate::output::print_report(&Envelope {
            schema_version: 5,
            command: "record show".into(),
            outcome,
            data: result.ok(),
            error,
            writes: vec![],
            operation: None,
            next: vec![],
            notices: vec![],
        });
        return Ok(status);
    }
    let record = result?;
    let escape = |s: &str| crate::github::reads::escape_untrusted(s, s.len()).0;
    println!("record {}", record.oid);
    println!("tree {}", record.tree);
    for parent in record.parents {
        println!("parent {parent}");
    }
    println!("author {}", escape(&record.author));
    println!("author-time {}", record.author_time);
    println!("committer {}", escape(&record.committer));
    println!("committer-time {}", record.committer_time);
    if !record.text_exact {
        println!("warning: Record text is not exact");
    }
    println!();
    for line in record.message.lines() {
        println!("{}", escape(line));
    }
    Ok(0)
}

#[derive(clap::Args)]
pub(super) struct CommitArgs {
    /// Commit only these files, relative to the current directory
    #[arg(value_name = "FILE")]
    files: Vec<String>,
    /// Message; repeat for further paragraphs
    #[arg(short, long, value_name = "TEXT")]
    message: Vec<String>,
    /// Read the message from a file, "-" for standard input
    #[arg(short = 'F', long, value_name = "PATH", conflicts_with = "message")]
    message_file: Option<PathBuf>,
    /// Leave untracked files out instead of refusing them
    #[arg(long)]
    tracked: bool,
    /// List the hunks of the tracked files as JSON and write nothing
    #[arg(long, conflicts_with_all = ["hunk", "message", "message_file", "dry_run", "plan_sum"])]
    list_hunks: bool,
    /// Commit this hunk of --list-hunks, repeatable
    #[arg(long, value_name = "ID")]
    hunk: Vec<String>,
    /// Show what the commit would take, with its plan sum, and write nothing
    #[arg(long)]
    dry_run: bool,
    /// Commit only if the plan still has this sum
    #[arg(long, value_name = "SUM", conflicts_with = "dry_run")]
    plan_sum: Option<String>,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
}

/// `None`: no message source was chosen.
fn message(parts: &[String], file: &Option<PathBuf>) -> Result<Option<String>> {
    let Some(path) = file else {
        let given = !parts.is_empty();
        return Ok(given.then(|| parts.join("\n\n")));
    };
    let mut text = String::new();
    if path.as_os_str() == "-" {
        std::io::stdin().read_to_string(&mut text)?;
    } else {
        text = std::fs::read_to_string(path)
            .map_err(|e| Error::usage(format!("{}: {e}", path.display())))?;
    }
    Ok(Some(text))
}

pub(super) fn commit(args: CommitArgs, amend: bool) -> Result<u8> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let json = args.json;
    let refuse = |code, message: String, next: &str| {
        Ok(record_store::refuse(
            amend,
            json,
            Refusal::new(code, message, next),
        ))
    };
    // a command that commits repairs an interrupted commit itself and reports in its own form
    let top = match record_store::top(&cwd) {
        Ok(top) => top,
        Err(refusal) => return Ok(record_store::refuse(amend, json, refusal)),
    };
    let help = if amend {
        "stw amend --help"
    } else {
        "stw commit --help"
    };
    let mut named = Vec::new();
    for file in &args.files {
        let Some(path) = git::inside(&top, &cwd, file) else {
            let message = format!("{file} is not a file inside this worktree");
            return refuse("file-required", message, "git status");
        };
        named.push(path);
    }
    if !args.hunk.is_empty() && !named.is_empty() {
        let message = "--hunk chooses the files itself; leave out the paths".into();
        return refuse("usage", message, help);
    }
    if args.list_hunks {
        return Ok(record_store::list_hunks(&cwd, &named));
    }
    let message = match message(&args.message, &args.message_file) {
        Ok(message) => message,
        Err(error) => return refuse("file-required", error.to_string(), help),
    };
    let ask = Ask {
        message,
        named,
        hunks: args.hunk,
        tracked: args.tracked,
        amend,
        reword: None,
        dry_run: args.dry_run,
        plan_sum: args.plan_sum,
    };
    Ok(record_store::record(&cwd, ask, args.json))
}

#[derive(clap::Args)]
pub(super) struct CopyArgs {
    /// Record OID, full or a unique prefix
    oid: String,
    /// Apply to files without creating a Record or a Revision
    #[arg(long)]
    no_commit: bool,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
}

pub(super) fn copy(args: CopyArgs) -> Result<u8> {
    let mut progress = crate::record::copy::Progress::default();
    let json = args.json;
    let result = apply(args, &mut progress);
    super::files_cmd::report_failure("record copy", json, result, progress)
}

fn apply(args: CopyArgs, progress: &mut crate::record::copy::Progress) -> Result<u8> {
    let source = crate::record::show::read(&args.oid)?;
    let source = gix::ObjectId::from_hex(source.oid.as_bytes())?;
    let checkout = git::Checkout::open(&std::env::current_dir()?, true, Some(progress))?;
    let done = crate::record::copy::apply(checkout, source, args.no_commit, progress)?;
    if args.json {
        use stw_model::{Envelope, Outcome};
        crate::output::print_report(&Envelope {
            schema_version: 5,
            command: "record copy".into(),
            outcome: Outcome::Done,
            data: Some(
                serde_json::json!({"source":source.to_string(),"tree":done.tree.to_string(),"head":done.head.map(|id| id.to_string())}),
            ),
            writes: progress.writes.clone(),
            operation: done.operation.map(stw_model::OperationId),
            next: vec![],
            notices: vec![],
            error: None,
        });
    } else if let Some(head) = done.head {
        println!("copied {source} as {head}");
    } else {
        println!("applied {source} to the worktree; edit the files and run stw commit");
    }
    Ok(crate::error::exit::OK)
}

pub(super) fn reword(args: RewordArgs) -> Result<u8> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let message = match message(&args.message, &args.message_file) {
        Ok(message) => message,
        Err(error) => {
            return Ok(record_store::refuse_reword(
                args.json,
                Refusal::new("file-required", error.to_string(), "stw reword --help"),
            ))
        }
    };
    let ask = Ask {
        amend: true,
        reword: Some(args.oid),
        message,
        dry_run: args.dry_run,
        plan_sum: args.plan_sum,
        ..Default::default()
    };
    Ok(record_store::record(&cwd, ask, args.json))
}
