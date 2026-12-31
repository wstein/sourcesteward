//! What the page shows, read anew for each answer.
use crate::overview::{self, State};
use crate::task_storage::store::STATE;
use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use stw_model::web::{Overview, TaskState, WebRepository, WebTask};

/// What the present viewer shows and no command records yet: identifiers, the page has the words.
const UNAVAILABLE: [&str; 7] = [
    "votes",
    "findings",
    "needs-owner",
    "author",
    "files-and-lines",
    "activity",
    "focus",
];

/// The main checkout (or bare Git directory) of the repository around `dir`.
pub(super) fn root(dir: &Path) -> Option<PathBuf> {
    let repo = crate::repo::discover::discover(dir)?;
    crate::repo::worktrees::main_work_tree(&repo)
        .unwrap_or_else(|| repo.common_dir().to_owned())
        .canonicalize()
        .ok()
}

pub(super) fn overview(roots: &[PathBuf]) -> Overview {
    Overview {
        api: "v1".into(),
        version: crate::version::full(),
        unavailable: UNAVAILABLE.map(String::from).to_vec(),
        repositories: roots
            .iter()
            .zip(names(roots))
            .map(|(root, name)| repository(root, name))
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

fn repository(root: &Path, name: String) -> WebRepository {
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
        tasks: Vec::new(),
    };
    out.registered = registered(root);
    if let Err(why) = checkout(root, &mut out) {
        unread(&mut out, root, "cannot read the checkout", why);
    }
    match overview::tasks(root) {
        Ok(Some(found)) => {
            out.id = found.repository;
            out.tasks = tasks(found.tasks);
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

fn tasks(found: Vec<overview::Task>) -> Vec<WebTask> {
    let ids: BTreeSet<&str> = found.iter().map(|task| task.id.as_str()).collect();
    let short: Vec<String> = found.iter().map(|task| short(&ids, &task.id)).collect();
    found
        .into_iter()
        .zip(short)
        .map(|(task, short)| WebTask {
            id: task.id,
            short,
            title: task.title,
            state: match task.state {
                State::Created => TaskState::Created,
                State::Active => TaskState::Active,
                State::Elsewhere => TaskState::Elsewhere,
                State::Landed => TaskState::Landed,
                State::Abandoned => TaskState::Abandoned,
                State::Unknown => TaskState::Unknown,
            },
            stream: task.stream,
            holder: task.holder,
            worktree: task
                .worktree
                .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned())),
            created_at: task.created_at,
            claimed_at: task.claimed_at,
            since: task.since,
            records: task.records.map(|n| n as u64),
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
