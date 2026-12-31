//! What the page shows, read anew for each answer; only files and lines of the Tasks come from behind it.
use super::numbers::{Job, Numbers};
use super::waits;
use crate::overview::{self, Checkout, Phase, State, Tool, Work};
use crate::task_storage::store::STATE;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use stw_model::web::{
    AgentTool, Overview, TaskState, Unavailable, WebRepository, WebTask, WebWork,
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

pub(super) fn overview(roots: &[PathBuf], numbers: &Numbers) -> Overview {
    Overview {
        api: "v1".into(),
        version: crate::version::full(),
        unavailable: UNAVAILABLE.to_vec(),
        repositories: roots
            .iter()
            .zip(names(roots))
            .map(|(root, name)| repository(root, name, numbers))
            .collect(),
    }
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

fn repository(root: &PathBuf, name: String, numbers: &Numbers) -> WebRepository {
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
            let jobs = found.tasks.iter().filter_map(job).collect();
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
    let head = crate::status::head_facts(&repo)?;
    out.branch = head.branch;
    out.upstream = head.upstream.name;
    out.ahead = head.ahead.map(|n| n as u64);
    out.behind = head.behind.map(|n| n as u64);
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

/// A claimed Task has files to read; a planned one has changed nothing and an ended one is not shown.
fn job(task: &overview::Task) -> Option<Job> {
    matches!(task.state, State::Active | State::Elsewhere).then(|| Job {
        id: task.id.clone(),
        dir: task.worktree.clone().unwrap_or_default(),
        checkout: task.worktree.is_some(),
        base: task.base,
        recorded: task.recorded,
    })
}

fn tool(tool: Tool) -> AgentTool {
    match tool {
        Tool::Claude => AgentTool::Claude,
        Tool::Codex => AgentTool::Codex,
        Tool::Grok => AgentTool::Grok,
        Tool::Agy => AgentTool::Agy,
    }
}

fn state(task: &overview::Task, work: Option<Work>) -> TaskState {
    let checkout = work.map_or_else(Checkout::default, |work| Checkout {
        changed: [work.files, work.unsaved]
            .iter()
            .any(|n| n.is_some_and(|n| n > 0))
            .then_some(true),
        unrecorded: work.unrecorded,
    });
    let records = task.records.unwrap_or(0);
    match overview::phase(task.state, records, task.on_stream, checkout) {
        Phase::OnStream => TaskState::OnStream,
        Phase::NotStarted => TaskState::NotStarted,
        Phase::Unsaved => TaskState::Unsaved,
        Phase::InWork => TaskState::InWork,
        Phase::Planned => TaskState::Planned,
        Phase::Elsewhere => TaskState::Elsewhere,
        Phase::Landed => TaskState::Landed,
        Phase::Abandoned => TaskState::Abandoned,
        Phase::Unreadable => TaskState::Unreadable,
    }
}

fn tasks(found: Vec<overview::Task>, work: impl Fn(&str) -> Option<Work>) -> Vec<WebTask> {
    let ids: BTreeSet<&str> = found.iter().map(|task| task.id.as_str()).collect();
    let short: Vec<String> = found.iter().map(|task| short(&ids, &task.id)).collect();
    found
        .into_iter()
        .zip(short)
        .map(|(task, short)| {
            let work = match task.state {
                State::Created => Some(overview::work(
                    Path::new(""),
                    false,
                    None,
                    None,
                    std::time::Instant::now(),
                )),
                // Nothing of it can be read: unknown, not "not read yet".
                State::Unknown => Some(Work::default()),
                _ => work(&task.id),
            };
            let state = state(&task, work);
            let held = task.holder.as_deref().and_then(Tool::of_agent);
            WebTask {
                author: task.author.map(tool),
                tool: task
                    .holder
                    .is_some()
                    .then(|| held.or(task.author))
                    .flatten()
                    .map(tool),
                work: work.map(|work| WebWork {
                    files: work.files,
                    unsaved: work.unsaved,
                    added: work.added,
                    removed: work.removed,
                    unrecorded: work.unrecorded,
                }),
                id: task.id,
                short,
                title: task.title,
                state,
                stream: task.stream,
                holder: task.holder,
                worktree: task
                    .worktree
                    .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned())),
                created_at: task.created_at,
                claimed_at: task.claimed_at,
                since: task.since.filter(|_| state != TaskState::OnStream),
                records: task.records.map(|n| n as u64),
                activity: task.activity,
            }
        })
        .collect()
}

fn short(ids: &BTreeSet<&str>, id: &str) -> String {
    let shared = ids
        .iter()
        .filter(|other| **other != id)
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
