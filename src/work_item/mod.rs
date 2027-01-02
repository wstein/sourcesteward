//! `stw wi`: the work items of a repository.
pub(crate) mod domain;
use crate::error::{Error, Result};
use crate::task_storage::store::read;
use crate::task_storage::store::source;
use crate::task_storage::store::work_items::{self as store, Change, Item, New};
use crate::task_storage::Id;
use domain::{Kind, Priority, State};
use serde_json::{json, Value};
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::PathBuf;

#[derive(clap::Args)]
#[group(multiple = false)]
pub(crate) struct Text {
    /// The description as Markdown.
    #[arg(long, value_name = "TEXT")]
    description: Option<String>,
    /// Read the description from a file, or from standard input with `-`.
    #[arg(short = 'F', long, value_name = "PATH")]
    description_file: Option<PathBuf>,
}

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    /// Show or enter where the work items of this repository are kept.
    Source {
        #[command(subcommand)]
        action: Option<SourceAction>,
        /// Print a machine-readable result.
        #[arg(long, global = true)]
        json: bool,
    },
    /// Plan a work item and print its number.
    ///
    /// A title is enough for a draft. The description is Markdown with the sections `## Why`, `## Scope` (features),
    /// `## Reproduce` (bugs) and `## Done when`.
    Create {
        title: String,
        #[arg(long, value_enum, default_value = "feature")]
        kind: Kind,
        /// P0 is the most urgent.
        #[arg(long, value_enum, default_value = "P2")]
        priority: Priority,
        #[command(flatten)]
        text: Text,
        /// Keep a number given elsewhere, such as WI-0007.
        #[arg(long, value_name = "WI")]
        number: Option<String>,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Print the description template of a kind, to fill in and pass with `-F`.
    Template {
        #[arg(value_enum)]
        kind: Kind,
    },
    /// Change the named fields as a new version.
    Set {
        /// The work item, such as WI-0007.
        wi: String,
        /// A new title.
        #[arg(long)]
        title: Option<String>,
        #[arg(long, value_enum)]
        kind: Option<Kind>,
        #[arg(long, value_enum)]
        priority: Option<Priority>,
        #[command(flatten)]
        text: Text,
        /// Refuse unless this is still the current version.
        #[arg(long, value_name = "N")]
        expect_version: Option<u64>,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Show one work item.
    Show {
        /// The work item, such as WI-0007.
        wi: String,
        /// Show an earlier version.
        #[arg(long, value_name = "N")]
        version: Option<u64>,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// List the open work items, the most urgent first.
    List {
        /// Include closed work items.
        #[arg(long)]
        all: bool,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Show the versions of a work item, oldest first.
    History {
        /// The work item, such as WI-0007.
        wi: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Close a work item. Landing a Task never closes one.
    Close {
        /// The work item, such as WI-0007.
        wi: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Open a closed work item again.
    Reopen {
        /// The work item, such as WI-0007.
        wi: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
}

#[derive(clap::Subcommand)]
pub(crate) enum SourceAction {
    /// Keep the work items of this repository in another one, such as the workspace around it.
    ///
    /// PATH is the main checkout of a registered repository. It is stored relative to this main checkout in the
    /// private metadata.
    Set { path: PathBuf },
}

fn place(action: Option<SourceAction>) -> Result<Done> {
    if let Some(SourceAction::Set { path }) = action {
        let (entry, changed) = source::set(&path)?;
        let outcome = if changed { "changed" } else { "unchanged" };
        let writes: &[&str] = if changed { &["metadata"] } else { &[] };
        return Ok(Done {
            warnings: Vec::new(),
            json: json!({"outcome":outcome, "writes":writes, "source":{"path":entry.path, "repository":entry.repository, "unknown":null}}),
            text: format!("{outcome} {}\n", shown(&entry.path)),
        });
    }
    let (value, text) = match source::show()? {
        None => (Value::Null, "this repository\n".to_owned()),
        Some((entry, lost)) => {
            let mut text = format!("{}  {}\n", shown(&entry.path), shown(&entry.repository));
            if let Some(why) = &lost {
                let _ = writeln!(text, "unknown: {}", shown(why));
            }
            (
                json!({"path":entry.path, "repository":entry.repository, "unknown":lost}),
                text,
            )
        }
    };
    Ok(Done {
        warnings: Vec::new(),
        json: json!({"outcome":"shown", "writes":[], "source":value}),
        text,
    })
}

impl Text {
    fn read(self) -> Result<Option<String>> {
        let text = match (self.description, self.description_file) {
            (Some(text), _) => text,
            (None, None) => return Ok(None),
            (None, Some(path)) => {
                let named = |e: std::io::Error| Error::usage(format!("{}: {e}", path.display()));
                // One byte more than the limit tells that it is passed, without reading the rest.
                let limit = domain::DESCRIPTION_LIMIT as u64 + 1;
                let mut bytes = Vec::new();
                if path.as_os_str() == "-" {
                    std::io::stdin().take(limit).read_to_end(&mut bytes)
                } else {
                    std::fs::File::open(&path)
                        .and_then(|file| file.take(limit).read_to_end(&mut bytes))
                }
                .map_err(named)?;
                if bytes.len() > domain::DESCRIPTION_LIMIT {
                    return Err(Error::preflight("the description is longer than 1 MiB"));
                }
                String::from_utf8(bytes)
                    .map_err(|_| Error::preflight("the description is not UTF-8"))?
            }
        };
        domain::description(&text).map_err(Error::preflight)?;
        Ok(Some(text))
    }
}

fn wi(input: &str) -> Result<u32> {
    domain::number(input).map_err(Error::preflight)
}

fn title(input: &str) -> Result<String> {
    Ok(domain::title(input).map_err(Error::preflight)?.to_owned())
}

fn fields(item: &Item) -> Value {
    let v = &item.fields;
    json!({
        "work_item": domain::reference(item.number),
        "id": v.id,
        "version": v.version,
        "title": v.title,
        "kind": v.kind.as_str(),
        "priority": v.priority.as_str(),
        "state": v.state.as_str(),
        "actor": v.actor,
        "at": v.at,
    })
}

/// Text from people, safe for a terminal.
fn shown(text: &str) -> String {
    crate::github::reads::escape_untrusted(text, usize::MAX).0
}

struct Done {
    json: Value,
    text: String,
    warnings: Vec<String>,
}

fn written(outcome: &str, item: &Item) -> Done {
    let reference = domain::reference(item.number);
    let writes: &[&str] = if outcome == "unchanged" {
        &[]
    } else {
        &["metadata"]
    };
    Done {
        warnings: Vec::new(),
        json: json!({"outcome":outcome, "writes":writes, "work_item":fields(item)}),
        text: match outcome {
            "created" => format!("{reference}\n"),
            _ => format!("{outcome} {reference}  version {}\n", item.fields.version),
        },
    }
}

fn set(number: u32, change: &Change, outcome: &str) -> Result<Done> {
    let (item, changed) = store::change(number, change)?;
    Ok(written(if changed { outcome } else { "unchanged" }, &item))
}

fn state(input: &str, state: State, outcome: &str) -> Result<Done> {
    let change = Change {
        state: Some(state),
        ..Change::default()
    };
    set(wi(input)?, &change, outcome)
}

fn show(number: u32, wanted: Option<u64>) -> Result<Done> {
    let (item, current, kept_in) = store::show(number, wanted)?;
    let v = &item.fields;
    let mut text = format!(
        "{}  {}\nState: {}\nKind: {}\nPriority: {}\nVersion: {} of {current}\n",
        domain::reference(item.number),
        shown(&v.title),
        v.state.as_str(),
        v.kind.as_str(),
        v.priority.as_str(),
        v.version,
    );
    if !item.description.is_empty() {
        text.push('\n');
        for line in item.description.lines() {
            let _ = writeln!(text, "{}", shown(line));
        }
    }
    let tasks = tasks(kept_in, &item.fields.id)?;
    if !tasks.is_empty() {
        text.push_str("\nTasks:\n");
        for task in &tasks {
            let _ = writeln!(
                text,
                "  {}  {}  {}",
                task["id"].as_str().unwrap_or_default(),
                task["state"].as_str().unwrap_or_default(),
                shown(task["title"].as_str().unwrap_or("?"))
            );
        }
    }
    let mut value = fields(&item);
    value["tasks"] = json!(tasks);
    value["description"] = json!(item.description);
    value["current_version"] = json!(current);
    Ok(Done {
        warnings: Vec::new(),
        json: json!({"outcome":"shown", "writes":[], "work_item":value}),
        text,
    })
}

/// The Tasks of this repository that link the item with this ID.
fn tasks(place: Id, id: &str) -> Result<Vec<Value>> {
    let cwd = std::env::current_dir()?;
    let Some(view) = read::tasks(&cwd)? else {
        return Ok(Vec::new());
    };
    let linking = read::linking(&view, place, id)?;
    Ok(view
        .tasks
        .iter()
        .filter(|task| linking.contains(&task.id))
        .map(|task| {
            let state = match task.state {
                read::State::Created => "planned",
                read::State::Active | read::State::Elsewhere => "active",
                read::State::Finished => "finished",
                read::State::Landed => "landed",
                read::State::Abandoned => "abandoned",
                read::State::Unknown => "unreadable",
            };
            json!({"id":task.id, "state":state, "title":task.title})
        })
        .collect())
}

fn list(all: bool) -> Result<Done> {
    let mut items = store::list()?;
    items.retain(|(_, item)| {
        all || item
            .as_ref()
            .map_or(true, |item| item.fields.state == State::Open)
    });
    // One that cannot be read comes first, so that it is not overlooked.
    items.sort_by_key(|(number, item)| {
        (item.as_ref().ok().map(|item| item.fields.priority), *number)
    });
    let mut text = String::new();
    let mut rows = vec![];
    for (number, item) in items {
        let reference = domain::reference(number);
        match item {
            Ok(item) => {
                let v = &item.fields;
                let _ = writeln!(
                    text,
                    "{reference}  {}  {}  {}  {}",
                    v.priority.as_str(),
                    v.state.as_str(),
                    v.kind.as_str(),
                    shown(&v.title)
                );
                rows.push(fields(&item));
            }
            Err(error) => {
                let why = error.to_string();
                let _ = writeln!(text, "{reference}  unreadable  {}", shown(&why));
                rows.push(json!({"work_item":reference, "state":"unreadable", "blocker":why}));
            }
        }
    }
    Ok(Done {
        warnings: Vec::new(),
        json: json!({"outcome":"listed", "writes":[], "work_items":rows}),
        text,
    })
}

fn history(number: u32) -> Result<Done> {
    let versions = store::history(number)?;
    let mut text = String::new();
    let mut rows = vec![];
    let mut before: Option<&Item> = None;
    for item in &versions {
        let v = &item.fields;
        let changed: Vec<&str> = before.map_or_else(Vec::new, |old| {
            let o = &old.fields;
            [
                ("title", o.title != v.title),
                ("kind", o.kind != v.kind),
                ("priority", o.priority != v.priority),
                ("state", o.state != v.state),
                ("description", old.description != item.description),
            ]
            .into_iter()
            .filter_map(|(name, differs)| differs.then_some(name))
            .collect()
        });
        let what = if before.is_none() {
            "created".to_owned()
        } else {
            changed.join(", ")
        };
        let at =
            gix::date::Time::new(v.at, 0).format_or_unix(gix::date::time::format::ISO8601_STRICT);
        let _ = writeln!(text, "{}  {at}  {}  {what}", v.version, shown(&v.actor));
        let mut row = fields(item);
        row["changed"] = json!(changed);
        rows.push(row);
        before = Some(item);
    }
    Ok(Done {
        warnings: Vec::new(),
        json: json!({"outcome":"listed", "writes":[], "versions":rows}),
        text,
    })
}

fn create(
    input: &str,
    kind: Kind,
    priority: Priority,
    text: Text,
    number: Option<&str>,
) -> Result<Done> {
    let number = number.map(wi).transpose()?;
    let title = title(input)?;
    let description = text.read()?;
    // Without a text, say what the work item will need before a Task starts on it.
    let warnings = match description {
        Some(_) => Vec::new(),
        None => domain::missing_sections(kind, "")
            .into_iter()
            .map(|name| {
                format!(
                    "missing section {name}; see stw wi template {}",
                    kind.as_str()
                )
            })
            .collect(),
    };
    let new = New {
        number,
        title,
        kind,
        priority,
        description: description.unwrap_or_default(),
    };
    let mut done = written("created", &store::create(&new)?);
    done.warnings = warnings;
    Ok(done)
}

fn edit(input: &str, new_title: Option<&str>, mut change: Change, text: Text) -> Result<Done> {
    let number = wi(input)?;
    change.title = new_title.map(title).transpose()?;
    change.description = text.read()?;
    if change.title.is_none()
        && change.kind.is_none()
        && change.priority.is_none()
        && change.description.is_none()
    {
        return Err(Error::preflight(
            "name a field: --title, --kind, --priority, --description or -F",
        ));
    }
    set(number, &change, "changed")
}

pub(crate) fn run(action: Action) -> Result<u8> {
    let (command, json, result) = match action {
        Action::Template { kind } => {
            print!("{}", domain::template(kind));
            return Ok(0);
        }
        Action::Create {
            title,
            kind,
            priority,
            text,
            number,
            json,
        } => (
            "wi create",
            json,
            create(&title, kind, priority, text, number.as_deref()),
        ),
        Action::Set {
            wi,
            title,
            kind,
            priority,
            text,
            expect_version,
            json,
        } => {
            let change = Change {
                kind,
                priority,
                expect: expect_version,
                ..Change::default()
            };
            ("wi set", json, edit(&wi, title.as_deref(), change, text))
        }
        Action::Show {
            wi: input,
            version,
            json,
        } => (
            "wi show",
            json,
            wi(&input).and_then(|number| show(number, version)),
        ),
        Action::List { all, json } => ("wi list", json, list(all)),
        Action::Source { action, json } => {
            let command = if action.is_some() {
                "wi source set"
            } else {
                "wi source"
            };
            (command, json, place(action))
        }
        Action::History { wi: input, json } => ("wi history", json, wi(&input).and_then(history)),
        Action::Close { wi, json } => ("wi close", json, state(&wi, State::Closed, "closed")),
        Action::Reopen { wi, json } => ("wi reopen", json, state(&wi, State::Open, "reopened")),
    };
    if !json {
        let done = result?;
        for warning in &done.warnings {
            eprintln!("warning: {warning}");
        }
        print!("{}", done.text);
        return Ok(0);
    }
    let (mut value, code) = match result {
        Ok(mut done) => {
            if command == "wi create" {
                done.json["warnings"] = json!(done.warnings);
            }
            (done.json, 0)
        }
        Err(error) => (
            json!({"outcome":if error.exit_code()==1 {"failed"} else {"refused"}, "writes":[], "blocker":error.to_string()}),
            error.exit_code(),
        ),
    };
    value["schema_version"] = json!(1);
    value["command"] = json!(command);
    crate::output::print_json(&value);
    Ok(code)
}
