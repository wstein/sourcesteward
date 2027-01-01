//! Read a single registered repository without opening a workspace or taking a claim.
use crate::error::Result;
use crate::repo;
use crate::status::escape_for_text;
use crate::task_storage::store::{self, read};
use serde_json::{json, Value};
use std::path::Path;

pub(super) fn applies() -> bool {
    if crate::record::git::in_task() {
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

fn state(task: &read::Task) -> &'static str {
    match task.state {
        read::State::Created => "created",
        read::State::Active => "active",
        read::State::Elsewhere => "elsewhere",
        read::State::Finished => "finished",
        read::State::Landed => "landed",
        read::State::Abandoned => "abandoned",
        read::State::Unknown => "unknown",
    }
}

// A planned Task omits the Record list until it has a base.
fn record_count(task: &read::Task) -> Option<usize> {
    task.records
        .or((task.state == read::State::Created).then_some(0))
}

fn row(task: &read::Task) -> Value {
    json!({
        "id": task.id,
        "title": task.title,
        "state": state(task),
        "stream": task.stream,
        "holder": task.holder,
        "records": record_count(task).map(|_| task.history.iter().map(ToString::to_string).collect::<Vec<_>>()),
        "base": task.base.map(|id| id.to_string()),
    })
}

// A Task's Records form a chain. A new commit on top leaves every old ID
// reachable. An amend or rebase replaces the suffix after the last survivor.
fn replaced(repo: &gix::Repository, task: &read::Task, head: gix::ObjectId) -> Option<usize> {
    for (count, &record) in task.history.iter().rev().enumerate() {
        if repo::is_ancestor(repo, record, head).ok()? {
            return Some(count);
        }
    }
    task.records
}

// A Git checkout and a journaled undo can leave the same HEAD. Compare
// with the saved tip after the journaled steps, whoever is reading status.
fn shortened_tip(
    repo: &gix::Repository,
    top: &Path,
    task: &read::Task,
    head: gix::ObjectId,
) -> Result<Option<gix::ObjectId>> {
    let (Some(base), Some(&saved)) = (task.base, task.history.last()) else {
        return Ok(None);
    };
    if head == saved || !repo::is_ancestor(repo, head, saved)? {
        return Ok(None);
    }
    let kept = store::commit::after_undo(
        repo,
        top,
        &task.id,
        &task.history,
        base,
        ToString::to_string,
    )?;
    let tip = kept.last().copied().unwrap_or(base);
    Ok((head != tip && repo::is_ancestor(repo, head, tip)?).then_some(tip))
}

pub(in crate::cli) fn describe(
    top: &Path,
    json: bool,
    data: &mut Value,
) -> Result<Option<stw_model::Next>> {
    let Some(view) = read::tasks(top)? else {
        return Ok(None);
    };
    let current = view
        .tasks
        .iter()
        .find(|t| t.worktree.as_deref() == Some(top));
    if json {
        data["repository"] = json!(view.repository);
        data["tasks"] = Value::Array(view.tasks.iter().map(row).collect());
        data["task"] = json!(null);
    } else if current.is_none() {
        println!("Repository {}", view.repository);
        for t in &view.tasks {
            println!(
                "Task {}  {}  {}  Records: {}",
                t.id,
                state(t),
                escape_for_text(t.title.as_deref().unwrap_or("?")),
                record_count(t).map_or_else(|| "?".into(), |n| n.to_string())
            );
        }
    }
    let Some(task) = current else { return Ok(None) };
    let checkout = repo::open(top)?;
    let head = checkout.head_id()?.detach();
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
        .map(|base| crate::task::work::own(&checkout, task, head, base, &others));
    let base = work.as_ref().and_then(|w| w.base);
    let unrecorded = work.as_ref().and_then(|w| w.unassigned.as_ref());
    let rewritten = unrecorded.and_then(|_| replaced(&checkout, task, head));
    let mut blockers = Vec::new();
    let mut next = None;
    if let Some(saved) = shortened_tip(&checkout, top, task, head)? {
        blockers.push(format!(
            "stw task finish: Task history shortened before saved tip {saved}"
        ));
        next = Some(stw_model::Next {
            command: "git reflog show HEAD".into(),
            why: format!("Inspect the checkout history. Preserve any work before returning to saved tip {saved} with git checkout --detach {saved} in a clean worktree."),
        });
    }
    // Peeling HEAD alone loses whether Git would move a branch on commit.
    if let Some(name) = checkout.head_name()? {
        let branch =
            repo::branch_short(name.as_ref()).unwrap_or_else(|| name.as_bstr().to_string());
        blockers.push(format!(
            "stw task finish: HEAD is attached to {branch}; detach HEAD to finish"
        ));
        next.get_or_insert_with(|| stw_model::Next {
            command: "git checkout --detach".into(),
            why: format!("Detach at the current commit {head} and leave the branch in place."),
        });
    }
    if tip.is_none() {
        blockers.push("stw task finish: Stream tip unavailable".into());
    }
    let on_stream = work.as_ref().is_some_and(|own| own.on_stream) || task.on_stream;
    let mut warnings = Vec::new();
    if base.is_none() && !on_stream {
        warnings.push("cannot distinguish Task work from other commits");
    }
    let mut info = Vec::new();
    if tip.is_some() && base.is_some() && base != tip {
        info.push("Task base differs from Stream tip");
    }
    if on_stream {
        info.push("Records already on the Stream");
    }
    if unrecorded.is_some_and(|ids| !ids.is_empty()) {
        info.push("unrecorded commits");
    }
    if json {
        let mut detail = row(task);
        detail["head"] = json!(head.to_string());
        detail["checkout_base"] = json!(base.map(|id| id.to_string()));
        detail["stream_tip"] = json!(tip.map(|id| id.to_string()));
        detail["unrecorded"] =
            json!(unrecorded.map(|ids| ids.iter().map(ToString::to_string).collect::<Vec<_>>()));
        detail["rewritten_records"] = json!(rewritten);
        // No native review evidence is available in this storage version.
        detail["review_impact"] = Value::Null;
        detail["info"] = json!(info);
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
        for id in &task.history {
            println!("Record {id}");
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
