//! `stw data`: the records under `refs/stw/data` (D-20261219-11). `append` writes, `read` and `list` read.
use std::io::Read;
use std::path::PathBuf;

use clap::{Args, Subcommand};
use serde_json::{json, Value};
use stw_model::{data::*, DecisionId, NitId, Repo};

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
    #[command(hide = true)]
    Push {
        #[arg(long = "remote")]
        _remote: Option<String>,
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
    let ctx = open_place(args.place, "stw data --help", repository)?;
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
            let repo = crate::output::model_repo(&ctx.repo)?;
            let number = data::append(&ctx, &category, &id, &event)?;
            let mut report = Report::new("done");
            report.writes = vec!["local-refs"];
            report.field(
                "data",
                json!(DataWrite {
                    items: vec![DataResult {
                        repo,
                        dry_run: false,
                        changes: vec![],
                        category: Some(category.clone()),
                        id: Some(id.clone()),
                        event: Some(number),
                        remote: None,
                        updated: vec![],
                        oversized: vec![],
                    }]
                }),
            );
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
                    return Err(missing_event(&category, &id, n, events.len()));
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
            let decision = if event.is_none() && category == "decisions" {
                decision(&id, &events)
            } else {
                None
            };
            let nit = if event.is_none() && category == "debt-ledger" {
                nit(&id, &events, crate::output::model_repo(&ctx.repo)?)
            } else {
                None
            };
            report.field(
                "data",
                json!(DataRead {
                    category,
                    id,
                    events,
                    decision,
                    nit
                }),
            );
            Ok(report)
        }
        DataCommand::Push { .. } => Err(Refusal::usage(
            "removed-command",
            "stw data push was removed. Use stw push --data",
            "stw push --data",
        )),
        DataCommand::Fetch { remote } => {
            let repo = crate::output::model_repo(&ctx.repo)?;
            let fetched = data::fetch(&ctx, &remote)?;
            let mut report = Report::new("done");
            if !fetched.updated.is_empty() {
                report.writes = vec!["local-refs"];
            }
            report.text = if fetched.updated.is_empty() {
                format!("Nothing new from {remote}.\n")
            } else {
                format!("From {remote}: {}\n", fetched.updated.join(", "))
            };
            if let Some(note) = fetched.oversized_note() {
                report.text.push_str(&format!("{note}\n"));
            }
            report.field(
                "data",
                json!(DataWrite {
                    items: vec![DataResult {
                        repo,
                        dry_run: false,
                        changes: vec![],
                        category: None,
                        id: None,
                        event: None,
                        remote: Some(remote),
                        updated: fetched.updated,
                        oversized: fetched.oversized,
                    }]
                }),
            );
            Ok(report)
        }
        DataCommand::List { category } => {
            let records = data::list(&ctx, category.as_deref())?;
            let mut report = Report::new("listed");
            report.text = records.iter().map(|(c, i)| format!("{c}/{i}\n")).collect();
            if records.is_empty() {
                report.text = "No records.\n".into();
            }
            report.field(
                "data",
                json!(DataList {
                    total: Some(records.len() as u64),
                    next_cursor: None,
                    items: records
                        .into_iter()
                        .map(|(category, id)| DataRecord { category, id })
                        .collect(),
                }),
            );
            Ok(report)
        }
    }
}

fn missing_event(category: &str, id: &str, n: usize, count: usize) -> Refusal {
    Refusal::new(
        "not-found",
        format!("{category}/{id} has {count} event(s), not {n}"),
        format!("stw data read {category} {id}"),
    )
}

#[cfg(test)]
mod recovery_hint_tests {
    #[test]
    fn missing_event_hint_parses_as_generated() {
        let error = super::missing_event("decisions", "D-1", 99, 1);
        assert!(
            crate::cli::next_command_tests::next_command_parses(&error.next),
            "{}",
            error.next
        );
    }
}

// A record may come from an older tool or contain arbitrary JSON objects. Keep
// its events readable even when they do not describe one of the known entities.
fn decision(id: &str, events: &[Value]) -> Option<Decision> {
    let (first, rest) = events.split_first()?;
    if first["type"] != "opened" {
        return None;
    }
    let mut row = Decision {
        id: DecisionId(id.into()),
        date: first["date"].as_str()?.into(),
        by: first["by"].as_str()?.into(),
        status: first["status"].as_str()?.into(),
        scope: first["scope"].as_str()?.into(),
        text: first["text"].as_str()?.into(),
        source: first["source"].as_str()?.into(),
        replaces: first["replaces"]
            .as_str()?
            .split_whitespace()
            .filter(|s| *s != "-")
            .map(|s| DecisionId(s.into()))
            .collect(),
        replaced_by: vec![],
    };
    for event in rest {
        match event["type"].as_str() {
            Some("status") => {
                row.status = event["status"].as_str()?.into();
                row.by = "owner".into();
            }
            Some("superseded") => row
                .replaced_by
                .push(DecisionId(event["by_id"].as_str()?.into())),
            Some("corrected") => {
                let field = match event["field"].as_str()? {
                    "text" => &mut row.text,
                    "scope" => &mut row.scope,
                    "source" => &mut row.source,
                    _ => return None,
                };
                *field = event["value"].as_str()?.into();
            }
            _ => {}
        }
    }
    if !row.replaced_by.is_empty() {
        row.status = "superseded".into();
    }
    Some(row)
}

fn nit(id: &str, events: &[Value], store: Repo) -> Option<Nit> {
    // A public event opened in a standalone checkout used the legacy root alias for the
    // checkout itself. Private records and explicit moves name the root instead.
    const LEGACY_NIT_ROOT: &str = "workspace";
    let key = |name: &str| Repo(if name == LEGACY_NIT_ROOT { "." } else { name }.into());
    let Some(first) = events.first().filter(|e| e["type"] == "opened") else {
        return None;
    };
    let (Some(repo), Some(text), Some(source)) = (
        first["repo"].as_str(),
        first["text"].as_str(),
        first["source"].as_str(),
    ) else {
        return None;
    };
    let private = first["private"].as_bool().unwrap_or(false);
    let mut row = Nit {
        id: NitId(id.into()),
        repo: if repo == LEGACY_NIT_ROOT && !private {
            store
        } else {
            key(repo)
        },
        file: first["file"].as_str().map(String::from),
        kind: None,
        state: "open".into(),
        text: text.into(),
        source: source.into(),
        private,
    };
    for event in events {
        match event["type"].as_str() {
            Some("opened" | "kind") => {
                if let Some(kind @ ("test" | "doc" | "behaviour")) = event["kind"].as_str() {
                    row.kind = Some(kind.into());
                }
            }
            Some("linked" | "moved") => {
                if let Some(file) = event["file"].as_str().filter(|s| !s.is_empty()) {
                    row.file = Some(file.into());
                }
                if event["type"] == "moved" {
                    if let Some(repo) = event["repo"].as_str().filter(|s| !s.is_empty()) {
                        row.repo = key(repo);
                    }
                }
            }
            Some(state @ ("done" | "dropped")) => row.state = state.into(),
            _ => {}
        }
    }
    Some(row)
}
