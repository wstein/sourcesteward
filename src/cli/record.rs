//! `stw record commit` and its alias `stw commit`.
use std::io::Read;
use std::path::PathBuf;

use crate::change::record_store::{self, Ask};
use crate::error::{Error, Result};
use crate::record::git;
use crate::record::publish::Refusal;

#[derive(clap::Subcommand)]
pub(super) enum RecordAction {
    /// Changes the Task: commit the current contents of its tracked files
    #[command(after_help = super::EXIT_CODES)]
    Commit(CommitArgs),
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

fn message(args: &CommitArgs) -> Result<String> {
    let Some(path) = &args.message_file else {
        return Ok(args.message.join("\n\n"));
    };
    let mut text = String::new();
    if path.as_os_str() == "-" {
        std::io::stdin().read_to_string(&mut text)?;
    } else {
        text = std::fs::read_to_string(path)
            .map_err(|e| Error::usage(format!("{}: {e}", path.display())))?;
    }
    Ok(text)
}

pub(super) fn commit(args: CommitArgs) -> Result<u8> {
    let cwd = std::env::current_dir()?.canonicalize()?;
    let json = args.json;
    let refuse = |code, message: String, next: &str| {
        Ok(record_store::refuse(
            json,
            Refusal::new(code, message, next),
        ))
    };
    let (top, _) = match record_store::open(&cwd, !args.dry_run && !args.list_hunks) {
        Ok(found) => found,
        Err(refusal) => return Ok(record_store::refuse(json, refusal)),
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
        return refuse("usage", message, "stw commit --help");
    }
    if args.list_hunks {
        return Ok(record_store::list_hunks(&cwd, &named));
    }
    let message = match message(&args) {
        Ok(message) => message,
        Err(error) => return refuse("file-required", error.to_string(), "stw commit --help"),
    };
    let ask = Ask {
        message,
        named,
        hunks: args.hunk,
        tracked: args.tracked,
        amend: false,
        dry_run: args.dry_run,
        plan_sum: args.plan_sum,
    };
    Ok(record_store::record(&cwd, ask, args.json))
}
