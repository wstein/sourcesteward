//! Land the saved Revision of a finished Task on its Stream, by fast-forward only.
use super::*;
use crate::task_storage::{Lifecycle, Task};
use std::path::{Path, PathBuf};

/// What an approval is asked for.
pub struct Request {
    pub task: String,
    pub revision: u64,
    pub occurrence: String,
    pub head: String,
}

/// Why one saved Revision counts as approved. Whoever answers must only approve when a CLEAR of an independent
/// reviewer on exactly this occurrence is neither withdrawn nor opposed by a standing independent vote below zero,
/// and no blocking finding is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    /// The votes that approve.
    pub votes: Vec<String>,
    /// The review ref and the tip that the answer was read from (none: the ref does not exist), if the reviews
    /// live beside the State. The ref is held while the Stream moves, and the landing is refused when it moved on.
    pub review: Option<(String, Option<String>)>,
}

/// The reason of a refusal is shown to the caller.
type Approve<'a> = &'a dyn Fn(&Request) -> std::result::Result<Approval, String>;

#[derive(Debug, Default)]
pub struct Options {
    /// Only look whether the Task could land. Writes nothing and runs no check.
    pub dry_run: bool,
}

#[derive(Debug)]
pub struct Outcome {
    pub task: String,
    pub revision: u64,
    /// The full branch name of the Stream.
    pub branch: String,
    pub old: String,
    pub new: String,
    pub records: Vec<String>,
}

/// Everything a landing was decided on.
struct Plan {
    outcome: Outcome,
    approval: Approval,
    /// The checkout of the Stream's branch, when there is one.
    checkout: Option<PathBuf>,
}

fn open_in(dir: &Path) -> Result<gix::Repository> {
    let found = crate::repo::discover::discover(dir)
        .ok_or_else(|| Error::preflight("not a Git repository"))?;
    crate::repo::open_for_commit(found.git_dir()).map_err(refusal)
}

fn commit_id(hex: &str) -> Result<gix::ObjectId> {
    gix::ObjectId::from_hex(hex.as_bytes()).map_err(refusal)
}

/// A repository with a remote has its Streams there. Landing only here would give two histories.
fn require_local_authority(repo: &gix::Repository, branch: &str) -> Result<()> {
    let names: Vec<String> = repo.remote_names().iter().map(|n| n.to_string()).collect();
    if names.is_empty() {
        return Ok(());
    }
    let short = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    let upstream = repo
        .config_snapshot()
        .string(format!("branch.{short}.remote").as_str())
        .is_some();
    let what = if upstream {
        format!("the Stream {short} has an upstream")
    } else {
        format!(
            "the Stream {short} has no upstream, but the repository has remotes ({})",
            names.join(", ")
        )
    };
    let way = if upstream {
        String::new()
    } else {
        format!("; name the branch it belongs to with git branch --set-upstream-to=REMOTE/{short} {short}")
    };
    Err(Error::preflight(format!(
        "{what}; this version cannot land on a remote and does not land only locally beside one{way}"
    )))
}

/// The working trees that have `branch` checked out.
fn checkouts(repo: &gix::Repository, branch: &str) -> Vec<PathBuf> {
    let wanted = format!("ref: {branch}");
    let on = |git_dir: &Path| {
        std::fs::read_to_string(git_dir.join("HEAD")).is_ok_and(|head| head.trim() == wanted)
    };
    let mut found = Vec::new();
    if let Some(main) = crate::repo::worktrees::main_work_tree(repo) {
        if on(repo.common_dir()) {
            found.push(main);
        }
    }
    let linked = std::fs::read_dir(repo.common_dir().join("worktrees"));
    for admin in linked.into_iter().flatten().flatten() {
        if on(&admin.path()) {
            let link = std::fs::read_to_string(admin.path().join("gitdir")).unwrap_or_default();
            found.extend(Path::new(link.trim()).parent().map(Path::to_owned));
        }
    }
    found
}

/// A rebase or bisect of the branch detaches its HEAD: moving the branch under it would break that work.
fn require_no_detached_work(repo: &gix::Repository, branch: &str) -> Result<()> {
    let short = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    let linked = std::fs::read_dir(repo.common_dir().join("worktrees"));
    let admins = std::iter::once(repo.common_dir().to_owned()).chain(
        linked
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path()),
    );
    for admin in admins {
        let names = |file: &str, wanted: &str| {
            std::fs::read_to_string(admin.join(file))
                .is_ok_and(|text| text.lines().any(|line| line == wanted))
        };
        let rebased = [
            "rebase-merge/head-name",
            "rebase-apply/head-name",
            "rebase-merge/update-refs",
        ]
        .iter()
        .any(|file| names(file, branch));
        if rebased || names("BISECT_START", short) {
            return Err(Error::preflight(format!(
                "a rebase or bisect of {branch} is in progress (see {}); finish or abort it before landing",
                admin.display()
            )));
        }
    }
    Ok(())
}

fn stored_task(tree: &gix::Tree<'_>, id: &str) -> Result<Task> {
    let bytes = blob(tree, &format!("tasks/{}/{id}.cbor", &id[..2]))
        .map_err(|_| Error::preflight(format!("no Task {id}")))?;
    let document = Document::read(&bytes).map_err(refusal)?;
    // Landing rewrites the Task: unknown fields would be lost.
    let Document::Known(Entry::Task(task)) = document else {
        return Err(Error::preflight(format!(
            "this version cannot rewrite Task {id}; use a newer stw"
        )));
    };
    if key(task.id) != id {
        return Err(Error::preflight("Task identity mismatch"));
    }
    Ok(task)
}

/// Every condition of a landing, read from one metadata tree. The preview and the landing both use it.
fn plan(repo: &gix::Repository, id: &str, approve: Approve<'_>) -> Result<Plan> {
    // The record of the landing is written with it.
    crate::replay::configured_user(repo)
        .ok_or_else(|| Error::preflight("configure Git user.name and user.email"))?;
    let state = snapshot(repo)
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("run stw init first"))?;
    let tree = repo
        .find_commit(state)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    let task = stored_task(&tree, id)?;
    match task.lifecycle {
        Lifecycle::Open => {}
        Lifecycle::Landed => return Err(Error::preflight(format!("Task {id} is already landed"))),
        _ => return Err(Error::preflight(format!("Task {id} is abandoned"))),
    }
    let claimed = tree
        .lookup_entry_by_path(format!("claims/{id}.json").as_str())
        .map_err(refusal)?
        .is_some();
    let finished = tree
        .lookup_entry_by_path(format!("finished/{id}/current.json").as_str())
        .map_err(refusal)?
        .is_some();
    if claimed || !finished {
        return Err(Error::preflight(format!(
            "Task {id} is not finished; its author finishes and saves it with stw task finish --save"
        )));
    }
    let evidence = save::read_finished(repo, &tree, state, id, None)?;
    let manifest = evidence.manifest.as_ref().ok_or_else(|| {
        Error::preflight(format!(
            "Task {id} has no Records; there is nothing to land"
        ))
    })?;
    let digest = manifest.revision().map_err(refusal)?.digest;
    let saved = match evidence.current {
        Some(saved) if saved.digest == digest => saved,
        _ => {
            return Err(Error::preflight(format!(
                "the finished state of Task {id} is not saved; run stw task save {id}"
            )))
        }
    };
    let registration = registered(&tree).map_err(refusal)?;
    let branch = registration
        .streams
        .into_iter()
        .find(|stream| stream.id == task.target)
        .ok_or_else(|| Error::preflight("the Stream of the Task is not registered"))?
        .branch;
    require_local_authority(repo, &branch)?;
    let tip = crate::repo::resolve(repo, &branch)
        .ok_or_else(|| Error::preflight(format!("the Stream branch {branch} is missing")))?;
    let base = commit_id(&manifest.base.hex())?;
    let head = commit_id(&manifest.head.hex())?;
    if crate::repo::is_ancestor(repo, head, tip).map_err(refusal)? {
        return Err(Error::preflight(format!(
            "the Records of Task {id} are already on {branch}, but no landing is recorded; there is nothing to do"
        )));
    }
    if tip != base {
        return Err(Error::preflight(format!(
            "the base of Task {id} is out of date: {branch} is at {tip}, the saved Revision starts at {base}; \
             bring the Task onto {branch}, finish it with stw task finish --save and get the new Revision reviewed"
        )));
    }
    require_no_detached_work(repo, &branch)?;
    let found = checkouts(repo, &branch);
    if let Some(gone) = found.iter().find(|dir| !dir.is_dir()) {
        return Err(Error::preflight(format!(
            "{branch} is checked out in {}, which is missing; bring the folder back or run git worktree prune",
            gone.display()
        )));
    }
    if found.len() > 1 {
        return Err(Error::preflight(format!(
            "{branch} is checked out in {} working trees; keep it in one",
            found.len()
        )));
    }
    let checkout = found.into_iter().next();
    if let Some(dir) = &checkout {
        let there = crate::repo::open(dir).map_err(refusal)?;
        if let Some(operation) = crate::status::operation(&there) {
            return Err(Error::preflight(format!(
                "{operation} in progress in {}",
                dir.display()
            )));
        }
        crate::sync::fast_forward::check(&there, head).map_err(|e| {
            Error::preflight(format!("{} cannot follow the Stream: {e}", dir.display()))
        })?;
    }
    let approval = approve(&Request {
        task: id.to_owned(),
        revision: saved.number,
        occurrence: key(saved.occurrence),
        head: head.to_string(),
    })
    .map_err(Error::preflight)?;
    Ok(Plan {
        outcome: Outcome {
            task: id.to_owned(),
            revision: saved.number,
            branch,
            old: tip.to_string(),
            new: head.to_string(),
            records: manifest.records.iter().map(|r| r.hex()).collect(),
        },
        approval,
        checkout,
    })
}

/// Fast-forward the Stream from exactly the old tip, with its checkout when it has one.
fn move_stream(repo: &gix::Repository, plan: &Plan) -> Result<()> {
    let branch = plan.outcome.branch.as_str();
    let old = commit_id(&plan.outcome.old)?;
    let new = commit_id(&plan.outcome.new)?;
    let moved = match &plan.checkout {
        Some(dir) => {
            let there = crate::repo::open(dir).map_err(refusal)?;
            crate::sync::fast_forward::fast_forward_with(
                &there,
                new,
                &new.to_string(),
                &mut |head, _| {
                    let on = there.head_name().map_err(|e| e.to_string())?;
                    if head != old || on.is_none_or(|name| name.as_bstr() != branch) {
                        return Err("the checkout changed while landing".into());
                    }
                    Ok(())
                },
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        }
        None => repo
            .reference(
                branch,
                new,
                PreviousValue::MustExistAndMatch(old.into()),
                format!("merge {new}: Fast-forward"),
            )
            .map(|_| {
                crate::oplog::write::log_ref_update(
                    repo,
                    &crate::oplog::write::RefUpdate {
                        refname: branch,
                        old: Some(old),
                        new: Some(new),
                    },
                );
            })
            .map_err(|e| e.to_string()),
    };
    match moved {
        Ok(()) => Ok(()),
        Err(why) => Err(Error::preflight(format!(
            "{branch} did not move, nothing was landed: {why}"
        ))),
    }
}

/// The approval of the command line. This version records no review of a Task Revision, so it never approves.
pub(crate) fn no_approval(request: &Request) -> std::result::Result<Approval, String> {
    Err(format!(
        "Revision {}/{} has no effective review approval; this version cannot yet record one for a Task Revision, \
         so it cannot be landed",
        request.task, request.revision
    ))
}

pub fn land_with(
    dir: &Path,
    actor: &str,
    id: &str,
    options: &Options,
    approve: Approve<'_>,
) -> Result<Outcome> {
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to land a Task"));
    }
    save::path_id(id)?;
    let repo = open_in(dir)?;
    let plan = plan(&repo, id, approve)?;
    if options.dry_run {
        return Ok(plan.outcome);
    }
    move_stream(&repo, &plan)?;
    Ok(plan.outcome)
}
