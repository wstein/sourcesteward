//! Read-only Task list and detail from the same overview used by status and the Monitor.
use crate::error::{Error, Result};
use crate::status::escape_for_text;
use crate::task::domain::State;
use crate::task::work::{self, Work};
use crate::task_storage::store::read::{self, Details, Task};
use serde_json::{json, Value};
use std::fmt::Write as _;

fn row(task: &Task, observed: Option<Work>, details: Option<&Details>) -> Value {
    json!({
        "id": task.id,
        "title": task.title,
        "state": work::phase_for(task, observed).as_str(),
        "stream": task.stream,
        "holder": task.holder,
        "saved": details.and_then(|d| d.revisions.as_ref()).map(|r| !r.is_empty()),
        "records": task.records.or((task.state == State::Created).then_some(0)).map(|_| task.history.iter().map(ToString::to_string).collect::<Vec<_>>()),
    })
}

fn head(task: &Task) -> Option<String> {
    match task.worktree.as_deref() {
        Some(dir) => crate::repo::open(dir)
            .ok()?
            .head_id()
            .ok()
            .map(|id| id.to_string()),
        None if matches!(
            task.state,
            State::Finished | State::Landed | State::Abandoned
        ) =>
        {
            task.recorded.map(|id| id.to_string())
        }
        None => None,
    }
}

fn find<'a>(tasks: &'a [Task], input: &str) -> Result<&'a Task> {
    let prefix = input.to_ascii_uppercase();
    if prefix.is_empty()
        || prefix.len() > 21
        || !prefix
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a Task ID or its prefix"));
    }
    let matches: Vec<_> = tasks
        .iter()
        .filter(|task| task.id.starts_with(&prefix))
        .collect();
    match matches.as_slice() {
        [] => Err(Error::preflight(format!("no Task matches {prefix}"))),
        [task] => Ok(task),
        _ => Err(Error::preflight(format!(
            "ambiguous Task ID {prefix}; matches: {}",
            matches
                .iter()
                .map(|task| task.id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

fn document(id: Option<&str>) -> Result<Value> {
    let cwd = std::env::current_dir()?;
    let view = read::tasks(&cwd)?
        .ok_or_else(|| Error::preflight("repository is not registered; run stw init"))?;
    let selected = id.map(|id| find(&view.tasks, id)).transpose()?;
    let selected_id = selected.map(|task| task.id.as_str());
    let observed = work::observations(&view, selected_id);
    let details = read::details(&view, selected_id);
    let make = |task: &Task| row(task, observed.get(&task.id).copied(), details.get(&task.id));
    match selected {
        None => Ok(
            json!({"outcome":"listed", "writes":[], "repository":view.repository,
            "tasks":view.tasks.iter().map(make).collect::<Vec<_>>() }),
        ),
        Some(task) => {
            let mut item = make(task);
            let extra = details.get(&task.id);
            item["base"] = json!(task.base.map(|oid| oid.to_string()));
            item["head"] = json!(if task.worktree.is_none() {
                extra
                    .and_then(|d| d.kept_head)
                    .map(|id| id.to_string())
                    .or_else(|| head(task))
            } else {
                head(task)
            });
            item["worktree"] = json!(task
                .worktree
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()));
            item["work_items"] = json!(extra.map(|d| &d.items));
            item["revisions"] = json!(extra.and_then(|d| d.revisions.as_ref()));
            item["abandoned"] = json!(extra.and_then(|d| d.abandoned.as_ref()));
            item["contributors"] = json!(extra.and_then(|d| d.contributors.as_ref()));
            // Review state belongs to the separate Task-review work and is not inferred here.
            item["review"] = Value::Null;
            Ok(json!({"outcome":"shown", "writes":[], "repository":view.repository, "task":item}))
        }
    }
}

fn printable(value: &Value) -> String {
    value
        .as_str()
        .map(escape_for_text)
        .unwrap_or_else(|| "unknown".into())
}

/// One entry of a list of `task show`: an ID, or a work item.
fn item(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| crate::task::links::line(value), escape_for_text)
}

fn text(doc: &Value) -> String {
    let mut out = String::new();
    if let Some(rows) = doc["tasks"].as_array() {
        for task in rows {
            let _ = writeln!(
                out,
                "{}  {}  {}",
                printable(&task["id"]),
                printable(&task["state"]),
                printable(&task["title"])
            );
        }
    } else {
        let task = &doc["task"];
        for (label, key) in [
            ("Task", "id"),
            ("Title", "title"),
            ("State", "state"),
            ("Stream", "stream"),
            ("Holder", "holder"),
            ("Base", "base"),
            ("Head", "head"),
            ("Worktree", "worktree"),
        ] {
            let value = if matches!(key, "holder" | "base")
                && task[key].is_null()
                && task["state"] != "unreadable"
            {
                "none".to_owned()
            } else {
                printable(&task[key])
            };
            let _ = writeln!(out, "{label}: {value}");
        }
        for (label, key) in [
            ("Work items", "work_items"),
            ("Revisions", "revisions"),
            ("Records", "records"),
            ("Contributors", "contributors"),
        ] {
            match task[key].as_array() {
                Some(values) if values.is_empty() => {
                    let _ = writeln!(out, "{label}: none");
                }
                Some(values) => {
                    let _ = writeln!(out, "{label}:");
                    for value in values {
                        let _ = writeln!(out, "  {}", item(value));
                    }
                }
                None => {
                    let _ = writeln!(out, "{label}: unknown");
                }
            }
        }
        if let Some(by) = task["abandoned"]["by"].as_str() {
            let reason = task["abandoned"]["reason"].as_str();
            let reason = reason.map(|text| format!(": {}", escape_for_text(text)));
            let _ = writeln!(
                out,
                "Abandoned: by {}{}",
                escape_for_text(by),
                reason.unwrap_or_default()
            );
        }
        out.push_str("Review: not read\n");
    }
    out
}

pub(crate) fn run(id: Option<&str>, json_mode: bool) -> Result<u8> {
    let command = if id.is_some() {
        "task show"
    } else {
        "task list"
    };
    let result = document(id);
    if !json_mode {
        print!("{}", text(&result?));
        return Ok(0);
    }
    let (mut value, code) = match result {
        Ok(value) => (value, 0),
        Err(error) => (
            json!({"outcome":if error.exit_code()==1 { "failed" } else { "refused" }, "writes":[], "blocker":error.to_string()}),
            error.exit_code(),
        ),
    };
    value["schema_version"] = json!(1);
    value["command"] = json!(command);
    crate::output::print_json(&value);
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_have_one_heading_and_their_ids_unquoted() {
        let text = text(&json!({"task": {
            "records": ["1111", "2222"],
            "revisions": [],
            "work_items": [{"scope":"repository", "scope_id":"a\u{1b}b", "id":"WI-1"}],
        }}));
        assert!(text.contains("\nRecords:\n  1111\n  2222\n"), "{text}");
        assert!(text.contains("\nRevisions: none\n"), "{text}");
        assert!(
            text.contains("\nWork items:\n  WI-1 (repository a"),
            "{text}"
        );
        assert!(!text.contains('\u{1b}') && !text.contains('"'), "{text}");
    }

    #[test]
    fn incomplete_stream_check_is_explicit_in_text_and_json() {
        let task = crate::task_storage::store::read::copy_observation_tests::finished_for_test();
        let value = row(&task, Some(Work::default()), None);
        assert_eq!(value["state"], "finished-stream-unknown");
        assert!(text(&json!({"task": value})).contains("State: finished-stream-unknown"));
    }
}
