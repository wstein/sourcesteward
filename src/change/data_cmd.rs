//! `stw data`: the records under `refs/stw/data` (D-20261219-11). `append` writes, `read` and `list` read.
use std::io::Read;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use serde_json::{json, Value};

use super::args::Place;
use super::report::{render_report, Report};
use super::{data, open_place, Refusal, Result};

const HELP: &str = "\
A record is a chain of events under refs/stw/data/<category>/<id>, one canonical JSON object per event; a change
of a record is a new event. Categories: changes, backlog, decisions, debt-ledger, logbook (public) and dayboard,
conflicts, conflict-pins, messages (local, never pushed; messages are written by `stw message`). An id is one name of letters, digits, `_` and `-` (at most 120).";

#[derive(Args)]
#[command(subcommand_required = true, arg_required_else_help = true, after_help = HELP)]
pub(crate) struct DataArgs {
    #[command(subcommand)]
    command: DataCommand,
    #[command(flatten)]
    place: Place,
}

#[derive(Subcommand)]
enum DataCommand {
    /// Changes the repository: append one event (a JSON object from standard input) to a record
    Append {
        /// changes, backlog, decisions, debt-ledger, logbook, dayboard, conflicts, conflict-pins or messages
        category: String,
        /// The record
        id: String,
    },
    /// Reads one record: its events in order, or one of them
    Read {
        category: String,
        id: String,
        /// Only this event (1 is the first)
        #[arg(long, value_name = "N")]
        event: Option<usize>,
    },
    /// Reads the records, all or of one category
    List { category: Option<String> },
    /// Changes the remote: send the public records, fast-forward only (never automatic)
    Push {
        /// The remote to send to
        #[arg(long, value_name = "NAME", default_value = "origin")]
        remote: String,
    },
    /// Changes the repository: bring the public records of a remote in, fast-forward only
    Fetch {
        /// The remote to fetch from
        #[arg(long, value_name = "NAME", default_value = "origin")]
        remote: String,
    },
}

pub(crate) fn run(
    args: DataArgs,
    repository: impl FnOnce(Option<&std::path::Path>, &str) -> crate::error::Result<PathBuf>,
) -> u8 {
    let command = match &args.command {
        DataCommand::Append { .. } => "data append",
        DataCommand::Read { .. } => "data read",
        DataCommand::List { .. } => "data list",
        DataCommand::Push { .. } => "data push",
        DataCommand::Fetch { .. } => "data fetch",
    };
    let json = args.place.json;
    render_report(command, json, execute(args, repository))
}

fn execute(
    args: DataArgs,
    repository: impl FnOnce(Option<&std::path::Path>, &str) -> crate::error::Result<PathBuf>,
) -> Result<Report> {
    let ctx = open_place(args.place, "stw data", repository)?;
    match args.command {
        DataCommand::Append { category, id } => {
            if category == "changes" {
                return Err(Refusal::new(
                    "changes-are-written-by-land",
                    "the category changes is written by stw change land only",
                    "stw change land --help",
                ));
            }
            if category == "messages" {
                return Err(Refusal::new(
                    "messages-are-written-by-message",
                    "the category messages is written by stw message only",
                    "stw message --help",
                ));
            }
            let mut text = String::new();
            std::io::stdin()
                .take(1 << 20)
                .read_to_string(&mut text)
                .map_err(|e| {
                    Refusal::usage("usage", format!("standard input: {e}"), "stw data --help")
                })?;
            let event: Value = serde_json::from_str(&text).map_err(|e| {
                Refusal::usage(
                    "invalid-event",
                    format!("standard input is no JSON: {e}"),
                    "stw data --help",
                )
            })?;
            let number = data::append(&ctx, &category, &id, &event)?;
            let mut report = Report::new("done");
            report.writes = vec!["local-refs"];
            report.field("category", json!(category));
            report.field("id", json!(id));
            report.field("event", json!(number));
            report.text = format!("appended event {number} to {category}/{id}\n");
            Ok(report)
        }
        DataCommand::Read {
            category,
            id,
            event,
        } => {
            let mut events = data::events(&ctx, &category, &id)?;
            if events.is_empty() {
                return Err(Refusal::new(
                    "not-found",
                    format!("no record {category}/{id}"),
                    "stw data list",
                ));
            }
            if let Some(n) = event {
                if n == 0 || n > events.len() {
                    return Err(Refusal::new(
                        "not-found",
                        format!("{category}/{id} has {} event(s), not {n}", events.len()),
                        "stw data read",
                    ));
                }
                events = vec![events.swap_remove(n - 1)];
            }
            let mut report = Report::new("shown");
            report.text = events
                .iter()
                .map(|e| {
                    String::from_utf8_lossy(&data::canonical(e).unwrap_or_default()).into_owned()
                })
                .collect();
            report.field("category", json!(category));
            report.field("id", json!(id));
            report.field("events", json!(events));
            Ok(report)
        }
        DataCommand::Push { remote } => {
            let pushed = data::push(&ctx, &remote)?;
            let mut report = Report::new("done");
            report.field("remote", json!(remote));
            report.text = if pushed.is_empty() {
                format!("Nothing to send to {remote}.\n")
            } else {
                format!("Sent to {remote}: {}\n", pushed.join(", "))
            };
            report.field("pushed", json!(pushed));
            Ok(report)
        }
        DataCommand::Fetch { remote } => {
            let fetched = data::fetch(&ctx, &remote)?;
            let mut report = Report::new("done");
            if !fetched.updated.is_empty() {
                report.writes = vec!["local-refs"];
            }
            report.field("remote", json!(remote));
            report.text = if fetched.updated.is_empty() {
                format!("Nothing new from {remote}.\n")
            } else {
                format!("From {remote}: {}\n", fetched.updated.join(", "))
            };
            if let Some(note) = fetched.oversized_note() {
                report.text.push_str(&format!("{note}\n"));
            }
            report.field("updated", json!(fetched.updated));
            report.field("oversized", json!(fetched.oversized));
            Ok(report)
        }
        DataCommand::List { category } => {
            let records = data::list(&ctx, category.as_deref())?;
            let mut report = Report::new("shown");
            report.text = records.iter().map(|(c, i)| format!("{c}/{i}\n")).collect();
            if records.is_empty() {
                report.text = "No records.\n".into();
            }
            report.field(
                "records",
                json!(records
                    .iter()
                    .map(|(c, i)| json!({"category": c, "id": i}))
                    .collect::<Vec<_>>()),
            );
            Ok(report)
        }
    }
}
