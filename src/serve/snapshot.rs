//! What the page shows, read anew for each answer; only files and lines of the Tasks come from behind it.
use super::numbers::{Job, Numbers};
use super::waits;
use crate::overview::{self, Checkout, Phase, State, Tool, Work};
use crate::task_storage::store::STATE;
use std::collections::{BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use stw_model::web::{
    AgentTool, Overview, TaskState, Unavailable, WebBase, WebEnd, WebEnds, WebRepository, WebTask,
    WebWork,
};

const UNAVAILABLE: [Unavailable; 8] = [
    Unavailable::Votes,
    Unavailable::Findings,
    Unavailable::ReviewStates,
    Unavailable::NeedsOwner,
    Unavailable::Postponed,
    Unavailable::WorkItem,
    Unavailable::StaleClaim,
    Unavailable::Author,
];

/// The main checkout (or bare Git directory) of the repository around `dir`.
pub(super) fn root(dir: &Path) -> Option<PathBuf> {
    let repo = crate::repo::discover::discover(dir)?;
    crate::repo::worktrees::main_work_tree(&repo)
        .unwrap_or_else(|| repo.common_dir().to_owned())
        .canonicalize()
        .ok()
}

/// When the ended Tasks ended: asked for by the Tasks page only.
pub(super) fn ends(roots: &[PathBuf]) -> WebEnds {
    let ends = roots.iter().flat_map(|root| {
        let tasks = overview::tasks(root)
            .ok()
            .flatten()
            .map(|found| found.tasks);
        let repository = stand_in(root);
        tasks.into_iter().flatten().filter_map(move |task| {
            Some(WebEnd {
                repository: repository.clone(),
                at: task.ended_at?,
                task: task.id,
            })
        })
    });
    WebEnds {
        api: "v1".into(),
        ends: ends.collect(),
    }
}

pub(super) fn overview(roots: &[PathBuf], numbers: &Numbers) -> Overview {
    Overview {
        api: "v1".into(),
        version: crate::version::full(),
        workspace: workspace(roots),
        unavailable: UNAVAILABLE.to_vec(),
        repositories: roots
            .iter()
            .zip(names(roots))
            .map(|(root, name)| repository(root, name, numbers))
            .collect(),
    }
}

/// The name of the served folder that holds all served folders, if there is one.
fn workspace(roots: &[PathBuf]) -> Option<String> {
    let top = (roots.iter()).find(|top| roots.iter().all(|other| other.starts_with(top)))?;
    Some(top.file_name()?.to_string_lossy().into_owned())
}

/// The shortest tail of each folder that no other served folder has.
fn names(roots: &[PathBuf]) -> Vec<String> {
    let folders: Vec<Vec<_>> = roots
        .iter()
        .map(|root| {
            root.components()
                .filter_map(|part| match part {
                    Component::Normal(name) => Some(name.to_string_lossy()),
                    _ => None,
                })
                .collect()
        })
        .collect();
    let tail = |parts: &[_], n: usize| parts[parts.len().saturating_sub(n)..].join("/");
    folders
        .iter()
        .enumerate()
        .map(|(at, parts)| {
            (1..parts.len())
                .map(|n| (n, tail(parts, n)))
                .find(|(n, name)| {
                    folders
                        .iter()
                        .enumerate()
                        .all(|(other, parts)| other == at || tail(parts, *n) != *name)
                })
                .map_or_else(|| parts.join("/"), |(_, name)| name)
        })
        .collect()
}

/// The served folder that has this key, with its name.
pub(super) fn served(roots: &[PathBuf], key: &str) -> Option<(PathBuf, String)> {
    roots
        .iter()
        .zip(names(roots))
        .find(|(root, _)| stand_in(root) == key)
        .map(|(root, name)| (root.clone(), name))
}

pub(super) fn repository(root: &PathBuf, name: String, numbers: &Numbers) -> WebRepository {
    let key = stand_in(root);
    let mut out = WebRepository {
        key: key.clone(),
        name,
        id: key,
        registered: false,
        branch: None,
        files: None,
        upstream: None,
        ahead: None,
        behind: None,
        fetched_at: None,
        problem: None,
        push: waits::push(root),
        tasks: Vec::new(),
    };
    out.registered = registered(root);
    if let Err(why) = checkout(root, &mut out) {
        unread(&mut out, root, "cannot read the checkout", why);
    }
    match overview::tasks(root) {
        Ok(Some(found)) => {
            out.id = found.repository;
            let others = records(&found.tasks);
            let jobs = found
                .tasks
                .iter()
                .filter_map(|task| job(root, task, &others))
                .collect();
            numbers.refresh(root, jobs);
            out.tasks = tasks(found.tasks, |id| numbers.get(root, id));
        }
        Ok(None) => {}
        Err(why) => unread(&mut out, root, "cannot read the Tasks", why),
    }
    out
}

/// Whether there is state of `stw init`, readable or not: only a repository without any may be offered it.
fn registered(root: &Path) -> bool {
    crate::repo::open_isolated(root).map_or(true, |repo| {
        !matches!(repo.try_find_reference(STATE), Ok(None))
    })
}

/// The cause may name local paths: it goes to the terminal of `stw serve`, not into the answer.
fn unread(out: &mut WebRepository, root: &Path, what: &str, why: crate::error::Error) {
    // The page reads again and again: each cause is said once.
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let warning = format!("warning: {}: {what}: {why}", root.display());
    if SAID
        .lock()
        .is_ok_and(|mut said| said.insert(warning.clone()))
    {
        eprintln!("{warning}");
    }
    out.problem = Some(what.to_owned());
}

/// The same for the same folder, and tells nothing about it.
fn stand_in(root: &Path) -> String {
    let hex = crate::sha256::hex(root.as_os_str().as_encoded_bytes());
    format!("local-{}", &hex[..16])
}

/// Branch, uncommitted paths and distance to the upstream of the main checkout.
fn checkout(root: &Path, out: &mut WebRepository) -> crate::error::Result<()> {
    let repo = crate::repo::open(root)?;
    origin_distance(&repo, out)?;
    out.fetched_at = std::fs::metadata(repo.common_dir().join("FETCH_HEAD"))
        .and_then(|file| file.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|since| since.as_secs() as i64);
    if repo.workdir().is_some() {
        let changes = crate::status::changes(&repo, true)?;
        out.files = Some((changes.dirty_paths + changes.untracked) as u64);
    }
    Ok(())
}

/// The branch (a short commit ID for a detached HEAD) and the distance to origin, compared as the present viewer
/// does: without `origin` nothing, else HEAD against the same branch on origin, else against `origin/main`.
fn origin_distance(repo: &gix::Repository, out: &mut WebRepository) -> crate::error::Result<()> {
    let branch = repo
        .head_name()?
        .and_then(|name| crate::repo::branch_short(name.as_ref()));
    let head = repo.head_id().ok().map(|id| id.detach());
    out.branch = branch
        .clone()
        .or_else(|| head.map(|id| id.to_string()[..8].to_owned()));
    if repo.config_snapshot().string("remote.origin.url").is_none() {
        return Ok(());
    }
    let same = branch.and_then(|branch| {
        let tip = crate::repo::resolve(repo, &format!("refs/remotes/origin/{branch}"))?;
        Some((format!("origin/{branch}"), tip))
    });
    let main = || {
        // A symbolic origin/main is no branch of origin.
        let name = "refs/remotes/origin/main";
        let found = repo.try_find_reference(name).ok()??;
        found.target().try_id()?;
        Some(("origin/main".to_owned(), crate::repo::resolve(repo, name)?))
    };
    let Some((name, tip)) = same.or_else(main) else {
        // origin without anything to compare with: unreadable, as there.
        out.upstream = Some("origin".to_owned());
        return Ok(());
    };
    out.upstream = Some(name);
    if let Some(head) = head.filter(|_| !repo.is_shallow().unwrap_or(true)) {
        out.ahead = Some(crate::repo::count_range(repo, head, tip)? as u64);
        out.behind = Some(crate::repo::count_range(repo, tip, head)? as u64);
    }
    Ok(())
}

/// A claimed Task has a checkout to read; a finished one is counted from its Records.
pub(super) fn job(
    root: &Path,
    task: &overview::Task,
    others: &Arc<HashSet<gix::ObjectId>>,
) -> Option<Job> {
    matches!(
        task.state,
        State::Active | State::Elsewhere | State::Finished
    )
    .then(|| Job {
        id: task.id.clone(),
        // Never the folder the server was started in.
        dir: if task.state == State::Finished {
            root.to_owned()
        } else {
            task.worktree.clone().unwrap_or_else(|| root.to_owned())
        },
        checkout: task.state != State::Finished && task.worktree.is_some(),
        task: task.clone(),
        others: others.clone(),
    })
}

/// The short form of each Task ID, unique among them.
pub(super) fn shorts(found: &[overview::Task]) -> Vec<String> {
    let ids: BTreeSet<&str> = found.iter().map(|task| task.id.as_str()).collect();
    found.iter().map(|task| short(&ids, &task.id)).collect()
}

/// The Records of all Tasks: none of them is another Task's unassigned work.
pub(super) fn records(tasks: &[overview::Task]) -> Arc<HashSet<gix::ObjectId>> {
    Arc::new(
        tasks
            .iter()
            .flat_map(|task| task.history.iter().copied())
            .collect(),
    )
}

pub(super) fn tool(tool: Tool) -> AgentTool {
    match tool {
        Tool::Claude => AgentTool::Claude,
        Tool::Codex => AgentTool::Codex,
        Tool::Grok => AgentTool::Grok,
        Tool::Agy => AgentTool::Agy,
    }
}

fn state(task: &overview::Task, work: Option<Work>) -> TaskState {
    let records = task.records.unwrap_or(0);
    // Not read yet, as right after the start.
    if work.is_none() && overview::awaits_checkout(task.state, records, task.on_stream) {
        return TaskState::Unread;
    }
    let checkout = work.map_or_else(Checkout::default, |work| Checkout {
        // Changed when a number says so, clean only when both are read.
        changed: match (work.files, work.unsaved) {
            (Some(files), _) if files > 0 => Some(true),
            (_, Some(unsaved)) if unsaved > 0 => Some(true),
            _ if work.dirty => Some(true),
            (Some(_), Some(_)) => Some(false),
            _ => None,
        },
        unrecorded: work.unassigned,
    });
    let on_stream = task.on_stream || work.is_some_and(|work| work.on_stream);
    match overview::phase(task.state, records, on_stream, checkout) {
        Phase::OnStream => TaskState::OnStream,
        Phase::NotStarted => TaskState::NotStarted,
        Phase::Unread => TaskState::Unread,
        Phase::Unsaved => TaskState::Unsaved,
        Phase::InWork => TaskState::InWork,
        Phase::Planned => TaskState::Planned,
        Phase::Elsewhere => TaskState::Elsewhere,
        Phase::Finished => TaskState::Finished,
        Phase::FinishedOnStream => TaskState::FinishedOnStream,
        Phase::Landed => TaskState::Landed,
        Phase::Abandoned => TaskState::Abandoned,
        Phase::Unreadable => TaskState::Unreadable,
    }
}

pub(super) fn web_work(work: Work) -> WebWork {
    WebWork {
        files: work.files,
        unsaved: work.unsaved,
        added: work.added,
        removed: work.removed,
        unassigned: work.unassigned,
    }
}

fn tasks(found: Vec<overview::Task>, work: impl Fn(&str) -> Option<Work>) -> Vec<WebTask> {
    let short = shorts(&found);
    found
        .into_iter()
        .zip(short)
        .map(|(task, short)| {
            let work = match task.state {
                State::Created => Some(overview::work(
                    Path::new(""),
                    false,
                    &task,
                    &HashSet::new(),
                    std::time::Instant::now(),
                )),
                // Nothing of it can be read: unknown, not "not read yet".
                State::Unknown => Some(Work::default()),
                _ => work(&task.id),
            };
            let state = state(&task, work);
            // Also once it is on the Stream: finish took a clean checkout.
            let finished = task.state == State::Finished;
            let held = task
                .holder
                .as_deref()
                .or(task.finished_by.as_deref())
                .and_then(Tool::of_agent);
            WebTask {
                author: task.author.map(tool),
                tool: (task.holder.is_some() || task.finished_by.is_some())
                    .then(|| held.or(task.author))
                    .flatten()
                    .map(tool),
                work: work.map(|work| {
                    let mut out = web_work(work);
                    if finished {
                        (out.unsaved, out.unassigned) = (Some(0), Some(0));
                    }
                    out
                }),
                id: task.id,
                short,
                title: task.title,
                state,
                stream: task.stream,
                holder: task.holder,
                finished_by: task.finished_by,
                worktree: task
                    .worktree
                    .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned())),
                created_at: task.created_at,
                claimed_at: task.claimed_at,
                since: task.since.filter(|_| state != TaskState::OnStream),
                records: task.records.map(|n| n as u64),
                copied: state == TaskState::FinishedOnStream
                    && work.is_some_and(|work| work.copied),
                base: task
                    .base
                    .filter(|_| !matches!(task.state, State::Landed | State::Abandoned))
                    .map(|base| WebBase {
                        commit: base.to_string(),
                        on_stream: task.base_on_stream,
                        task: task.stands_on,
                    }),
                record: task.history.last().map(ToString::to_string),
                record_at: task.recorded_at,
                activity: task.activity,
            }
        })
        .collect()
}

fn short(ids: &BTreeSet<&str>, id: &str) -> String {
    use std::ops::Bound::{Excluded, Unbounded};
    // In sorted order the longest shared start is with a neighbour.
    let below = ids.range::<str, _>((Unbounded, Excluded(id))).next_back();
    let above = ids.range::<str, _>((Excluded(id), Unbounded)).next();
    let shared = [below, above]
        .into_iter()
        .flatten()
        .map(|other| {
            id.bytes()
                .zip(other.bytes())
                .take_while(|(a, b)| a == b)
                .count()
        })
        .max()
        .unwrap_or(0);
    id.chars().take((shared + 1).max(4)).collect()
}
