//! Every Task of one repository with its derived state. Reads only, from one metadata tree.
use super::start::Claim;
use super::*;
use crate::task::checkout;
use crate::task::domain::{self, Life};
use crate::task_storage::{Lifecycle, Task as Stored};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

pub use crate::task::domain::State;
use crate::task::domain::Tool;

#[derive(Debug, PartialEq, Eq)]
pub struct Overview {
    pub repository: String,
    /// The main checkout, or the Git directory of a bare repository.
    pub root: PathBuf,
    /// Ordered by ID.
    pub tasks: Vec<Task>,
}

/// Times are Unix seconds. A value that the store does not tell is absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    /// Absent when this version cannot read the Task.
    pub title: Option<String>,
    pub state: State,
    /// Name of the target Stream.
    pub stream: Option<String>,
    /// The branch of the Stream.
    pub branch: Option<String>,
    pub holder: Option<String>,
    /// The declared author of the verified Finish, distinct from a current claim.
    pub finished_by: Option<String>,
    /// The checkout of the claim in this clone.
    pub worktree: Option<PathBuf>,
    pub created_at: Option<i64>,
    pub claimed_at: Option<i64>,
    /// Since when the Task is in its state: its creation for `Created`, its claim for `Active`. No command records
    /// when a checkout was lost or a Task ended.
    pub since: Option<i64>,
    pub records: Option<usize>,
    /// The Records, oldest first.
    pub history: Vec<gix::ObjectId>,
    /// The Task this one follows.
    pub predecessor: Option<String>,
    /// The commit the Task started from.
    pub base: Option<gix::ObjectId>,
    /// The last Record, else the base.
    pub recorded: Option<gix::ObjectId>,
    /// Whether every Record, at least one, is on the local Stream.
    pub on_stream: bool,
    /// The tool that the youngest Record with a known co-author names.
    pub author: Option<Tool>,
    /// The time of the youngest Record.
    pub recorded_at: Option<i64>,
    /// Of a landed or abandoned Task: the time of the youngest step that changed its file, where the history of the
    /// metadata tells it.
    pub ended_at: Option<i64>,
    /// When stw recorded something about the Task in the last hour, oldest first. Each recorded step counts once.
    /// Reviews and messages join this list when they are stored.
    pub activity: Vec<i64>,
}

/// How far back activity is read, and over how many metadata commits at most.
const ACTIVITY_SECONDS: i64 = 3600;
const ACTIVITY_COMMITS: usize = 1000;
/// How many metadata commits at most are compared to find when Tasks ended.
const ENDED_COMMITS: usize = 10_000;

/// `None` in a repository that `stw init` has not registered.
pub fn tasks(dir: &Path) -> Result<Option<Overview>> {
    let repo = crate::repo::discover::discover(dir)
        .ok_or_else(|| Error::preflight("not a Git repository"))?;
    let repo = crate::repo::open_isolated(repo.git_dir()).map_err(refusal)?;
    let Some(tip) = snapshot(&repo).map_err(refusal)? else {
        return Ok(None);
    };
    let tree = repo
        .find_commit(tip)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    let state = registered(&tree).map_err(refusal)?;
    let root = crate::repo::worktrees::main_work_tree(&repo)
        .unwrap_or_else(|| repo.common_dir().to_owned())
        .canonicalize()?;
    let mut tasks = BTreeMap::new();
    for (id, path) in files(&tree).map_err(refusal)? {
        let row = read(&repo, &tree, tip, &state, &id, &path);
        tasks.insert(id, row);
    }
    let now = gix::date::Time::now_local_or_utc().seconds;
    let ending = (tasks.values())
        .filter(|task| matches!(task.state, State::Landed | State::Abandoned))
        .map(|task| task.id.clone())
        .collect();
    let history =
        history(&repo, tip, tasks.len(), now - ACTIVITY_SECONDS, ending).map_err(refusal)?;
    for (id, time) in history.ended {
        if let Some(task) = tasks.get_mut(&id) {
            task.ended_at = Some(time);
        }
    }
    for (id, time) in history.created {
        if let Some(task) = tasks.get_mut(&id) {
            task.created_at = Some(time);
            if task.state == State::Created {
                task.since = Some(time);
            }
        }
    }
    for (id, times) in history.activity {
        if let Some(task) = tasks.get_mut(&id) {
            task.activity = times;
        }
    }
    Ok(Some(Overview {
        repository: key(state.repository),
        root,
        tasks: tasks.into_values().collect(),
    }))
}

/// ID and path of every Task file.
fn files(tree: &gix::Tree<'_>) -> StoreResult<Vec<(String, String)>> {
    let Some(tasks) = tree.lookup_entry_by_path("tasks")? else {
        return Ok(vec![]);
    };
    let mut files = vec![];
    for shard in tasks.object()?.try_into_tree()?.iter() {
        let shard = shard?;
        for file in shard.object()?.try_into_tree()?.iter() {
            let name = file?.filename().to_string();
            if let Some(id) = name.strip_suffix(".cbor") {
                let path = format!("tasks/{}/{name}", shard.filename());
                files.push((id.to_owned(), path));
            }
        }
    }
    Ok(files)
}

fn stored(tree: &gix::Tree<'_>, id: &str, path: &str) -> Option<Stored> {
    let raw = blob(tree, path).ok()?;
    match Document::read(&raw).ok()?.entry() {
        Ok(Entry::Task(task)) if key(task.id) == id => Some(task.clone()),
        _ => None,
    }
}

/// `Err` for a claim that cannot be trusted, `Ok(None)` for no claim.
fn claim_of(tree: &gix::Tree<'_>, id: &str) -> StoreResult<Option<Claim>> {
    let path = format!("claims/{id}.json");
    if tree.lookup_entry_by_path(&path)?.is_none() {
        return Ok(None);
    }
    let claim: Claim = serde_json::from_slice(&blob(tree, &path)?)?;
    if claim.task != id {
        return Err("claim of another Task".into());
    }
    Ok(Some(claim))
}

fn read(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    tip: gix::ObjectId,
    registration: &Registration,
    id: &str,
    path: &str,
) -> Task {
    let mut row = Task {
        id: id.to_owned(),
        title: None,
        state: State::Unknown,
        stream: None,
        branch: None,
        holder: None,
        finished_by: None,
        worktree: None,
        created_at: None,
        claimed_at: None,
        since: None,
        records: None,
        history: Vec::new(),
        predecessor: None,
        base: None,
        recorded: None,
        recorded_at: None,
        ended_at: None,
        on_stream: false,
        author: None,
        activity: Vec::new(),
    };
    let Some(task) = stored(tree, id, path) else {
        return row;
    };
    let stream = registration
        .streams
        .iter()
        .find(|stream| stream.id == task.target);
    row.stream = stream.map(|stream| stream.name.clone());
    row.branch = stream.map(|stream| stream.branch.clone());
    row.records = task.records.as_ref().map(Vec::len);
    let records: Vec<gix::ObjectId> = (task.records.iter().flatten())
        .filter_map(|record| gix::ObjectId::from_hex(record.hex().as_bytes()).ok())
        .collect();
    row.base = (task.base).and_then(|base| gix::ObjectId::from_hex(base.hex().as_bytes()).ok());
    row.recorded = records.last().copied().or(row.base);
    row.recorded_at = records.last().and_then(|record| {
        let commit = repo.find_commit(*record).ok()?;
        Some(commit.time().ok()?.seconds)
    });
    row.author = author(repo, &records);
    row.predecessor = task.predecessor.as_ref().map(|before| key(before.task));
    row.on_stream = stream
        .and_then(|stream| crate::repo::resolve(repo, &stream.branch))
        .is_some_and(|tip| {
            !records.is_empty()
                && (records.iter().rev())
                    .all(|record| crate::repo::is_ancestor(repo, *record, tip).unwrap_or(false))
        });
    row.history = records;
    let has_base = task.base.is_some();
    row.title = Some(task.title);
    let life = match task.lifecycle {
        Lifecycle::Open => Life::Open,
        Lifecycle::Landed => Life::Landed,
        Lifecycle::Abandoned => Life::Abandoned,
    };
    let Ok(claim) = claim_of(tree, id) else {
        // The end of a Task stands without its claim.
        if life != Life::Open {
            row.state = domain::state(life, has_base, None);
        }
        return row;
    };
    if let Some(claim) = claim {
        row.worktree = checkout::local(repo, id, &claim.generation);
        row.holder = Some(claim.actor);
        row.claimed_at = Some(claim.started_at);
    }
    let local = row.holder.is_some().then_some(row.worktree.is_some());
    row.state = domain::state(life, has_base, local);
    if row.state == State::Unknown && life == Life::Open && local.is_none() {
        if let Some(finish) = super::save::verified_finished(repo, tree, tip, id) {
            row.state = State::Finished;
            row.finished_by = Some(finish.actor);
            row.since = Some(finish.at);
        }
    }
    if row.state == State::Active {
        row.since = row.claimed_at;
    }
    row
}

/// From the youngest Record that names a known co-author; the newest fifty are asked.
fn author(repo: &gix::Repository, records: &[gix::ObjectId]) -> Option<Tool> {
    records.iter().rev().take(50).find_map(|record| {
        let commit = repo.find_commit(*record).ok()?;
        let message = commit.message_raw().ok()?.to_string();
        Tool::of_message(&message)
    })
}

#[derive(Default)]
struct History {
    /// From the metadata commit that says so.
    created: HashMap<String, i64>,
    activity: HashMap<String, Vec<i64>>,
    ended: HashMap<String, i64>,
}

/// One walk over the metadata commits for all Tasks: back to the last missing creation time, for activity back
/// to the first commit older than `since`, and for the Tasks of `ending` back to the step that changed them last.
fn history(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    wanted: usize,
    since: i64,
    mut ending: HashSet<String>,
) -> StoreResult<History> {
    let mut found = History::default();
    let mut recent = ACTIVITY_COMMITS;
    let mut older = ENDED_COMMITS;
    let mut next = Some(tip);
    while let Some(id) = next
        .filter(|_| recent > 0 || found.created.len() < wanted || (older > 0 && !ending.is_empty()))
    {
        // A shallow fetch leaves the older commits out: their Tasks have no known creation time.
        let Ok(commit) = repo.find_commit(id) else {
            break;
        };
        next = commit.parent_ids().next().map(|parent| parent.detach());
        let time = commit.time()?.seconds;
        let message = commit.message_raw()?.to_string();
        if let Some(task) = message.trim_end().strip_prefix("Create Task ") {
            found.created.insert(task.to_owned(), time);
        }
        if time < since {
            recent = 0;
        }
        let counted = recent > 0;
        let sought = older > 0 && !ending.is_empty();
        if !counted && !sought {
            continue;
        }
        recent = recent.saturating_sub(1);
        older = older.saturating_sub(1);
        // Without its parent a commit does not tell what it changed.
        let Some(Ok(parent)) = next.map(|id| repo.find_commit(id)) else {
            continue;
        };
        for task in changed(&commit.tree()?, &parent.tree()?)? {
            if ending.remove(&task) {
                found.ended.insert(task.clone(), time);
            }
            if counted {
                found.activity.entry(task).or_default().push(time);
            }
        }
    }
    for times in found.activity.values_mut() {
        times.sort_unstable();
    }
    Ok(found)
}

/// The IDs of the Task files that differ. Unchanged folders are not opened.
fn changed(tree: &gix::Tree<'_>, parent: &gix::Tree<'_>) -> StoreResult<Vec<String>> {
    let mut ids = Vec::new();
    for (shard, now) in entries(tree, "tasks")? {
        let path = format!("tasks/{shard}");
        if parent.lookup_entry_by_path(&path)?.map(|e| e.object_id()) == Some(now) {
            continue;
        }
        let before: HashMap<_, _> = entries(parent, &path)?.into_iter().collect();
        for (name, now) in entries(tree, &path)? {
            if before.get(&name) != Some(&now) {
                ids.extend(name.strip_suffix(".cbor").map(str::to_owned));
            }
        }
    }
    Ok(ids)
}

/// Names and objects of a folder, none where it does not exist.
fn entries(tree: &gix::Tree<'_>, path: &str) -> StoreResult<Vec<(String, gix::ObjectId)>> {
    let Some(folder) = tree.lookup_entry_by_path(path)? else {
        return Ok(vec![]);
    };
    let mut found = vec![];
    for entry in folder.object()?.try_into_tree()?.iter() {
        let entry = entry?;
        found.push((entry.filename().to_string(), entry.object_id()));
    }
    Ok(found)
}
