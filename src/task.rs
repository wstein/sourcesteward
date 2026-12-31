//! Plan work without claiming it or checking out files.
mod domain;
use crate::error::{Error, Result};
use crate::task_storage::{store, Entry, Lifecycle, Task};
use serde_json::json;

#[derive(clap::Subcommand)]
pub(crate) enum Action {
    /// Create a planned Task and print its ID. Leave the worktree and author claim for start.
    Create {
        title: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
        /// Registered Stream name. Defaults to the repository's configured or only Stream.
        #[arg(long)]
        into: Option<String>,
    },
}

pub(crate) fn run(action: Action) -> Result<u8> {
    let Action::Create { title, into, json } = action;
    report("task create", json, create(&title, into.as_deref()))
}

pub(crate) fn report(command: &str, json: bool, result: Result<String>) -> Result<u8> {
    if !json {
        println!("{}", result?);
        return Ok(0);
    }
    let (doc, code) = match result {
        Ok(id) => (json!({"schema_version":1,"command":command,"id":id}), 0),
        Err(e) => (
            json!({"schema_version":1,"command":command,"outcome":if e.exit_code()==1 {"failed"}else{"refused"},"blocker":e.to_string()}),
            e.exit_code(),
        ),
    };
    crate::output::print_json(&doc);
    Ok(code)
}

fn create(input: &str, into: Option<&str>) -> Result<String> {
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
            items: vec![],
            base: None,
            records: None,
            predecessor: None,
        }))
    })
}
