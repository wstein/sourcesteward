//! Read a single registered repository without opening a workspace or taking a claim.
use crate::error::Result;
use crate::repo;
use crate::status::escape_for_text;
use crate::task_storage::store::{self, read};
use serde_json::{json, Value};
use std::path::Path;

pub(super) fn applies() -> bool {
    if crate::record::git::in_task() || finished_here().is_some() || unbound_here().is_some() {
        return true;
    }
    let Ok(cwd) = std::env::current_dir() else {
        return false;
    };
    repo::default_root(&cwd).is_none()
        && repo::discover::discover(&cwd).is_some_and(|r| {
            r.workdir().is_some() && r.try_find_reference(store::STATE).ok().flatten().is_some()
        })
}

fn finished_here() -> Option<String> {
    let repo = repo::discover::discover(&std::env::current_dir().ok()?)?;
    store::save::finished_checkout(&repo)
}

fn unbound_here() -> Option<String> {
    let repo = repo::discover::discover(&std::env::current_dir().ok()?)?;
    store::reopen::unbound(&repo)
}

fn state(task: &read::Task, work: Option<crate::task::work::Work>) -> &'static str {
    crate::task::work::phase_for(task, work).as_str()
}

// A planned Task omits the Record list until it has a base.
fn record_count(task: &read::Task) -> Option<usize> {
    task.records
        .or((task.state == read::State::Created).then_some(0))
}

fn row(task: &read::Task, work: Option<crate::task::work::Work>) -> Value {
    json!({
        "id": task.id,
        "title": task.title,
        "state": state(task, work),
        "stream": task.stream,
        "holder": task.holder,
        "records": record_count(task).map(|_| task.history.iter().map(ToString::to_string).collect::<Vec<_>>()),
        "base": task.base.map(|id| id.to_string()),
    })
}

// A Task's Records form a chain. A saved ID can disappear after undo,
// checkout, amend or rebase. Only the last two replace a Record.
#[derive(Default)]
struct History<'a> {
    missing: &'a [gix::ObjectId],
    undone: &'a [gix::ObjectId],
    shortened: Option<gix::ObjectId>,
}

fn history<'a>(
    repo: &gix::Repository,
    top: &Path,
    task: &'a read::Task,
    head: gix::ObjectId,
) -> Result<History<'a>> {
    let mut found = History::default();
    let (Some(base), Some(&saved)) = (task.base, task.history.last()) else {
        return Ok(found);
    };
    if head == saved {
        return Ok(found);
    }
    let mut present = task.history.len();
    while present > 0 && !repo::is_ancestor(repo, task.history[present - 1], head)? {
        present -= 1;
    }
    found.missing = &task.history[present..];
    if found.missing.is_empty() {
        return Ok(found);
    }
    let kept = store::commit::after_undo(repo, top, &task.id, &task.history, base)?;
    let same = task.history.iter().zip(&kept).take_while(|(a, b)| a == b);
    found.undone = &task.history[present.max(same.count())..];
    let saved = kept.last().copied().unwrap_or(base);
    if head != saved && repo::is_ancestor(repo, head, saved)? {
        found.shortened = Some(saved);
    }
    Ok(found)
}

pub(in crate::cli) fn describe(
    top: &Path,
    files: &[crate::record::domain::File],
    json: bool,
    long: bool,
    data: &mut Value,
) -> Result<Option<stw_model::Next>> {
    let Some(view) = read::tasks(top)? else {
        return Ok(None);
    };
    let observed = crate::task::work::observations(&view, None);
    let current = view
        .tasks
        .iter()
        .find(|t| t.worktree.as_deref() == Some(top));
    if json {
        data["repository"] = json!(view.repository);
        data["tasks"] = Value::Array(
            view.tasks
                .iter()
                .map(|task| row(task, observed.get(&task.id).copied()))
                .collect(),
        );
        data["task"] = json!(null);
    } else if long || current.is_none() {
        println!("Repository {}", view.repository);
        if let Some(id) = unbound_here() {
            println!("Task {id} was reopened but this checkout is not bound yet; run stw task reopen {id} again");
        }
        let own = finished_here();
        let mut finished = 0;
        for t in &view.tasks {
            // The current Task has its own detailed entry below.
            if current.is_some_and(|task| task.id == t.id) {
                continue;
            }
            let phase = crate::task::work::phase_for(t, observed.get(&t.id).copied());
            let done = matches!(
                phase,
                crate::task::domain::Phase::FinishedOnStream
                    | crate::task::domain::Phase::Landed
                    | crate::task::domain::Phase::Abandoned
            ) || t.state == read::State::Finished && t.records == Some(0);
            if !long && done && own.as_ref() != Some(&t.id) {
                finished += 1;
                continue;
            }
            println!(
                "Task {}  {}  {}  Records: {}",
                t.id,
                state(t, observed.get(&t.id).copied()),
                escape_for_text(t.title.as_deref().unwrap_or("?")),
                record_count(t).map_or_else(|| "?".into(), |n| n.to_string())
            );
        }
        if finished > 0 {
            println!("{finished} finished");
        }
    }
    let Some(task) = current else { return Ok(None) };
    if task.state == read::State::Abandoned {
        if json {
            data["task"] = row(task, observed.get(&task.id).copied());
        } else {
            println!("Task {} is abandoned; its uncommitted changes stay here; run stw task reopen {} to take it up again", task.id, task.id);
        }
        return Ok(Some(stw_model::Next {
            command: format!("stw task reopen {}", task.id),
            why: "Take up the abandoned Task in its retained checkout.".into(),
        }));
    }
    let checkout = repo::open(top)?;
    let head = checkout.head()?.id().map(|id| id.detach());
    let tip = task
        .branch
        .as_deref()
        .and_then(|branch| repo::resolve(&checkout, branch));
    let others = view
        .tasks
        .iter()
        .flat_map(|t| t.history.iter().copied())
        .collect();
    let work = task
        .base
        .zip(head)
        .map(|(base, head)| crate::task::work::own(&checkout, task, head, base, &others));
    let base = work.as_ref().and_then(|w| w.base);
    let unrecorded = work.as_ref().and_then(|w| w.unassigned.as_ref());
    let records = match head {
        Some(id) => history(&checkout, top, task, id)?,
        None => History::default(),
    };
    let rewritten = work.as_ref().and_then(|own| own.rewritten);
    let mut blockers = Vec::new();
    let mut info = Vec::new();
    let mut no_op = Vec::new();
    let mut next = None;
    let available = crate::change::native_task::readiness(top, files).unwrap_or_else(|error| {
        crate::change::native_task::Readiness {
            finish: Err(crate::error::Error::preflight(error.to_string())),
            commit: Err(crate::error::Error::preflight(error.to_string())),
        }
    });
    let branch = checkout.head_name()?.map(|name| {
        repo::branch_short(name.as_ref()).unwrap_or_else(|| name.as_bstr().to_string())
    });
    for (id, command, check, note) in [
        (
            "commit",
            "stw commit",
            available.commit,
            "nothing to record",
        ),
        (
            "finish",
            "stw task finish",
            available.finish,
            "no Records to finish; use stw task finish --no-change",
        ),
    ] {
        let reason = match check {
            Ok(true) => continue,
            Ok(false) => {
                no_op.push(id);
                info.push(format!("{command}: {note}"));
                continue;
            }
            Err(error) => error,
        };
        let mut line = format!("Cannot run {command}: {reason}");
        if let Some(name) = &branch {
            line.push_str(&format!(" (attached to {name})"));
        }
        blockers.push(line);
    }
    if let Some(saved) = records.shortened {
        next = Some(stw_model::Next {
            command: "git reflog show HEAD".into(),
            why: format!("Inspect the checkout history. Preserve any work before returning to saved tip {saved} with git checkout --detach {saved} in a clean worktree."),
        });
    } else if let (Some(_), Some(id)) = (branch, head) {
        next = Some(stw_model::Next {
            command: "git checkout --detach".into(),
            why: format!("Detach at the current commit {id} and leave the branch in place."),
        });
    }
    let on_stream = work.as_ref().is_some_and(|own| own.on_stream) || task.on_stream;
    let mut warnings = Vec::new();
    if base.is_none() && !on_stream {
        warnings.push("cannot distinguish Task work from other commits");
    }

    if tip.is_some() && base.is_some() && base != tip {
        info.push("Task base differs from Stream tip".into());
    }
    if on_stream {
        info.push("Records already on the Stream".into());
    }
    if unrecorded.is_some_and(|ids| !ids.is_empty()) {
        info.push("unrecorded commits".into());
    }
    let linked = crate::task_storage::store::links::of_task(Some(view.state_tip), &task.id)
        .unwrap_or_default();
    info.extend(crate::task::links::notes(&linked));
    if json {
        let mut detail = row(task, observed.get(&task.id).copied());
        detail["head"] = json!(head.map(|id| id.to_string()));
        detail["checkout_base"] = json!(base.map(|id| id.to_string()));
        detail["stream_tip"] = json!(tip.map(|id| id.to_string()));
        detail["unrecorded"] =
            json!(unrecorded.map(|ids| ids.iter().map(ToString::to_string).collect::<Vec<_>>()));
        detail["rewritten_records"] = json!(rewritten);
        detail["missing_records"] = json!(records
            .missing
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>());
        detail["undone_records"] = json!(records
            .undone
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>());
        // No native review evidence is available in this storage version.
        detail["review_impact"] = Value::Null;
        detail["info"] = json!(info);
        detail["no_op"] = json!(no_op);
        detail["warnings"] = json!(warnings);
        detail["blockers"] = json!(blockers);
        data["task"] = detail;
    } else {
        println!(
            "Task {}  {}",
            task.id,
            escape_for_text(task.title.as_deref().unwrap_or("?"))
        );
        println!(
            "Stream {}  claimed by {}",
            escape_for_text(task.stream.as_deref().unwrap_or("?")),
            escape_for_text(task.holder.as_deref().unwrap_or("?"))
        );
        let show =
            |id: Option<gix::ObjectId>| id.map_or_else(|| "unknown".into(), |id| id.to_string());
        println!(
            "Base {}  checkout base {}  Stream tip {}",
            show(task.base),
            show(base),
            show(tip)
        );
        println!(
            "Rewritten Records: {}  Review impact: unknown",
            rewritten.map_or_else(|| "unknown".into(), |n| n.to_string())
        );
        let visible = task.history.len() - records.missing.len();
        for id in &task.history[..visible] {
            println!("Record {id}");
        }
        for id in records.missing {
            let note = if records.undone.contains(id) {
                " (undone)"
            } else {
                ""
            };
            println!("Record {id} (absent from HEAD){note}");
        }
        for id in unrecorded.into_iter().flatten() {
            println!("Unrecorded {id}");
        }
        for fact in info {
            println!("Info: {fact}");
        }
        for warning in warnings {
            println!("Warning: {warning}");
        }
        for reason in blockers {
            println!("Blocked: {}", escape_for_text(&reason));
        }
        if let Some(action) = &next {
            println!("Next: {}  {}", action.command, action.why);
        }
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unfinished_stream_observation_is_explicit_in_status_json() {
        let task = crate::task_storage::store::read::copy_observation_tests::finished_for_test();
        let value = row(&task, Some(crate::task::work::Work::default()));
        assert_eq!(value["state"], "finished-stream-unknown");
    }
}
