//! Open a finished Task again in the checkout it was finished in. The checkout's files and HEAD stay as they are.
use super::{locks, refusal};
use crate::change::store::Ctx;
use crate::error::{Error, Result};
use crate::task_storage::store::reopen as store;
use std::io::Write;
use std::path::{Path, PathBuf};

const BINDING: &str = "stw-task-binding";

pub(crate) struct Reopened {
    /// Both are absent for a Task that was not started.
    pub worktree: Option<PathBuf>,
    pub head: Option<gix::ObjectId>,
    /// `reopened`, `already-open` or `would-reopen`.
    pub outcome: &'static str,
    pub notes: Vec<String>,
}

/// The linked worktree that the start of the Task made: Git names it after the folder.
pub(super) fn checkout(repo: &gix::Repository, name: &str) -> Option<PathBuf> {
    crate::task::checkout::retained(repo, name)
}

/// `path` as a shell takes it for one word.
fn shell_word(path: &str) -> String {
    if path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c))
    {
        path.to_owned()
    } else {
        format!("'{}'", path.replace('\'', "'\\''"))
    }
}

/// Whether the binding is there already. Any other content is someone else's and stays.
fn bound(admin: &Path, expected: &str) -> Result<bool> {
    match std::fs::read_to_string(admin.join(BINDING)) {
        Ok(value) if value == expected => Ok(true),
        Ok(_) => Err(Error::preflight(format!(
            "the checkout is bound to something else; inspect {}",
            admin.join(BINDING).display()
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(refusal(error)),
    }
}

fn bind(admin: &Path, value: &str) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(admin).map_err(refusal)?;
    file.write_all(value.as_bytes()).map_err(refusal)?;
    file.persist(admin.join(BINDING)).map_err(refusal)?;
    Ok(())
}

/// What the author should know about the checkout. Nothing of it is changed.
fn notes(repo: &gix::Repository, finished_head: gix::ObjectId) -> Vec<String> {
    let mut notes = Vec::new();
    if let Some(operation) = repo.state() {
        notes.push(format!(
            "a Git operation is in progress in the checkout ({operation:?}); finish or abort it before stw commit"
        ));
    }
    if let Ok(Some(branch)) = repo.head_name() {
        notes.push(format!(
            "HEAD is on {}; stw commit needs a detached HEAD: git switch --detach",
            branch.shorten()
        ));
    }
    match repo.head_id() {
        Ok(head) if head.detach() != finished_head => notes.push(format!(
            "HEAD is at {head}, not at the kept {finished_head}; the work stays"
        )),
        _ => {}
    }
    if crate::status::changes(repo, true)
        .is_ok_and(|c| c.staged + c.unstaged + c.untracked + c.conflicts != 0)
    {
        notes.push("the checkout has uncommitted changes; they stay".to_owned());
    }
    notes
}

pub(crate) fn reopen(cwd: &Path, id: &str, dry_run: bool) -> Result<Reopened> {
    let actor = crate::change::claim::claim_agent(None)?;
    if actor == "unknown" {
        return Err(Error::preflight("set STW_ACTOR to reopen a Task"));
    }
    let ctx = Ctx::open(cwd).map_err(|e| Error::preflight(e.message))?;
    // The lock of the Task: a finish, a commit or another reopen of it does not run at the same time.
    let _lock = (!dry_run)
        .then(|| ctx.lock(id))
        .transpose()
        .map_err(|e| Error::preflight(e.message))?;
    let found = store::look(&ctx.repo, id, &actor)?;
    if let store::Found::Planned = found {
        if !dry_run {
            store::publish_replan(&ctx.repo, id, &actor)?;
        }
        return Ok(Reopened {
            worktree: None,
            head: None,
            outcome: if dry_run { "would-reopen" } else { "reopened" },
            notes: vec![format!("it is planned again; run stw task start {id}")],
        });
    }
    let (generation, head) = match &found {
        store::Found::Finished(finished) => (finished.generation.clone(), finished.head),
        store::Found::Open {
            generation, head, ..
        } => (generation.clone(), *head),
        store::Found::Planned => unreachable!("handled above"),
    };
    let name = format!("{id}-{generation}");
    let Some(worktree) = checkout(&ctx.repo, &name) else {
        let folder = crate::task::checkout::folder(&ctx.repo, &name)?;
        let folder = shell_word(&folder.to_string_lossy());
        return Err(Error::preflight(match found {
            store::Found::Finished(finished) => {
                let mut advice = format!(
                    "the checkout of Task {id} is not in this clone; in the main checkout run git worktree prune, then git worktree add --detach {folder} {head}, and retry stw task reopen {id}"
                );
                if let Some(kept) = finished.kept_head {
                    advice.push_str(&format!(
                        "; after reopening, bring the kept plain Git commits with git cherry-pick {head}..{kept}"
                    ));
                }
                advice
            }
            store::Found::Planned => unreachable!("handled above"),
            store::Found::Open { .. } => format!(
                "Task {id} is yours, but its checkout is not in this clone: started elsewhere or interrupted"
            ),
        }));
    };
    let linked = crate::repo::open_isolated(&worktree).map_err(refusal)?;
    let admin = linked.git_dir().canonicalize().map_err(refusal)?;
    let binding = format!("{id} {generation}");
    let is_bound = bound(&admin, &binding)?;
    let mut report = Reopened {
        notes: notes(&linked, head),
        worktree: Some(worktree),
        head: Some(head),
        outcome: if dry_run { "would-reopen" } else { "reopened" },
    };
    match found {
        store::Found::Planned => unreachable!("handled above"),
        store::Found::Open { .. } => {
            if is_bound {
                report.outcome = "already-open";
            } else if !dry_run {
                // A reopen stopped between the State and the binding: complete it.
                bind(&admin, &binding)?;
            }
        }
        store::Found::Finished(finished) => {
            let list = |ids: &[gix::ObjectId]| {
                let ids: Vec<_> = ids.iter().map(ToString::to_string).collect();
                ids.join(", ")
            };
            if !finished.on_stream.held.is_empty() {
                report.notes.push(format!(
                    "already on the Stream: {}; these Records cannot be amended or reworded",
                    list(&finished.on_stream.held)
                ));
            }
            if !finished.on_stream.copied.is_empty() {
                report.notes.push(format!(
                    "on the Stream as copies: {}",
                    list(&finished.on_stream.copied)
                ));
            }
            if !dry_run {
                // A finish that was killed after its publication leaves locks of its own.
                locks::recover(&admin, &binding)?;
                store::publish_reopen(&ctx.repo, id, &finished)?;
                crate::journal::kill_point("after-task-reopen");
                bind(&admin, &binding)?;
            }
        }
    }
    Ok(report)
}
