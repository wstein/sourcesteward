//! `stw task link`, `task links` and `task set`.
use crate::error::{Error, Result};
use crate::status::escape_for_text;
use crate::task_storage::store::links::{self, Edit, Linked, Target};
use crate::work_item::domain;
use serde_json::{json, Value};

#[derive(clap::Subcommand)]
pub(crate) enum LinkAction {
    /// Link a work item. Linking a started Task again reads the current version of the item anew.
    Add {
        /// The full Task ID.
        id: String,
        /// The work item, such as WI-0007.
        #[arg(long)]
        wi: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
    /// Remove the link to one work item; other links stay.
    Remove {
        /// The full Task ID.
        id: String,
        /// The work item, such as WI-0007, or the ID shown for an unknown one.
        #[arg(long)]
        wi: String,
        /// Print a machine-readable result.
        #[arg(long)]
        json: bool,
    },
}

fn number(input: &str) -> Result<u32> {
    domain::number(input).map_err(Error::preflight)
}

/// The IDs of the items given with `--wi`.
pub(super) fn items(inputs: &[String]) -> Result<Vec<crate::task_storage::WorkItemRef>> {
    let numbers = inputs
        .iter()
        .map(|input| number(input))
        .collect::<Result<Vec<_>>>()?;
    links::resolve(&numbers)
}

/// A work item of a Task in one line.
pub(super) fn line(value: &Value) -> String {
    let text = |key: &str| value[key].as_str().map(escape_for_text);
    let Some(reference) = text("work_item") else {
        return format!(
            "{} ({} {}) unknown",
            text("id").unwrap_or_else(|| "unknown".into()),
            text("scope").unwrap_or_else(|| "unknown".into()),
            text("scope_id").unwrap_or_else(|| "unknown".into())
        );
    };
    let mut line = format!("{reference}  {}", text("title").unwrap_or_default());
    if value["changed"] == true {
        line.push_str(&format!(
            "  (changed since version {}, now {})",
            value["read_version"], value["current_version"]
        ));
    }
    line
}

/// What `status` says about the work items of the current Task.
pub(crate) fn notes(linked: &[Linked]) -> Vec<String> {
    linked
        .iter()
        .map(|item| {
            let name = item.work_item.clone().unwrap_or_else(|| item.id.clone());
            match (&item.work_item, item.changed) {
                (None, _) => format!("work item {name} is unknown here"),
                (_, Some(true)) => format!("work item {name} changed since the Task read it"),
                _ => format!("work item {name}"),
            }
        })
        .collect()
}

fn output(
    command: &str,
    json_mode: bool,
    result: Result<(Value, Vec<String>, String)>,
) -> Result<u8> {
    if !json_mode {
        let (_, warnings, text) = result?;
        for warning in warnings {
            eprintln!("warning: {}", escape_for_text(&warning));
        }
        print!("{text}");
        return Ok(0);
    }
    let (mut value, code) = match result {
        Ok((value, ..)) => (value, 0),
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

fn edited(id: &str, change: &Edit, outcome: &str) -> Result<(Value, Vec<String>, String)> {
    let done = links::edit(id, change)?;
    let (outcome, writes): (&str, &[&str]) = if done.changed {
        (outcome, &["metadata"])
    } else {
        ("unchanged", &[])
    };
    Ok((
        json!({"outcome":outcome, "writes":writes, "id":id, "warnings":done.warnings}),
        done.warnings,
        format!("{outcome} {id}\n"),
    ))
}

pub(super) fn link(action: LinkAction) -> Result<u8> {
    match action {
        LinkAction::Add { id, wi, json } => output(
            "task link add",
            json,
            number(&wi).and_then(|wi| edited(&id, &Edit::Link(wi), "linked")),
        ),
        LinkAction::Remove { id, wi, json } => output(
            "task link remove",
            json,
            // An ID as shown for an unknown item removes it while its number cannot be read.
            if wi.len() == 21 {
                Ok(Target::Id(wi))
            } else {
                number(&wi).map(Target::Number)
            }
            .and_then(|target| edited(&id, &Edit::Unlink(target), "unlinked")),
        ),
    }
}

pub(super) fn set(id: &str, title: &str, json: bool) -> Result<u8> {
    let result = super::domain::title(title)
        .map_err(Error::preflight)
        .and_then(|title| edited(id, &Edit::Title(title.into()), "retitled"));
    output("task set", json, result)
}

pub(super) fn list(id: &str, json_mode: bool) -> Result<u8> {
    let result = links::of_task(None, id).map(|linked| {
        let value = json!(linked);
        let lines = value
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| format!("{}\n", line(item)))
            .collect::<String>();
        (
            json!({"outcome":"listed", "writes":[], "id":id, "work_items":value}),
            Vec::new(),
            lines,
        )
    });
    output("task links", json_mode, result)
}
