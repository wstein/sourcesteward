//! Every Task of one repository with its derived state. Reads only, from one metadata tree.
use super::start::Claim;
use super::*;
use crate::task::checkout;
use crate::task::domain::{self, Life};
use crate::task_storage::{Lifecycle, Task as Stored};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub use crate::task::domain::State;

#[derive(Debug, PartialEq, Eq)]
pub struct Overview {
    pub repository: String,
    /// The main checkout, or the Git directory of a bare repository.
    pub root: PathBuf,
    /// Ordered by ID.
    pub tasks: Vec<Task>,
}

/// Times are Unix seconds. A value that the store does not tell is absent.
#[derive(Debug, PartialEq, Eq)]
pub struct Task {
    pub id: String,
    /// Absent when this version cannot read the Task.
    pub title: Option<String>,
    pub state: State,
    /// Name of the target Stream.
    pub stream: Option<String>,
    pub holder: Option<String>,
    /// The checkout of the claim in this clone.
    pub worktree: Option<PathBuf>,
    pub created_at: Option<i64>,
    pub claimed_at: Option<i64>,
    /// Since when the Task is in its state: its creation for `Created`, its claim for `Active`. No command records
    /// when a checkout was lost or a Task ended.
    pub since: Option<i64>,
    pub records: Option<usize>,
}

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
        let row = read(&repo, &tree, &state, &id, &path);
        tasks.insert(id, row);
    }
    for (id, time) in created(&repo, tip, tasks.len()).map_err(refusal)? {
        if let Some(task) = tasks.get_mut(&id) {
            task.created_at = Some(time);
            if task.state == State::Created {
                task.since = Some(time);
            }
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
    registration: &Registration,
    id: &str,
    path: &str,
) -> Task {
    let mut row = Task {
        id: id.to_owned(),
        title: None,
        state: State::Unknown,
        stream: None,
        holder: None,
        worktree: None,
        created_at: None,
        claimed_at: None,
        since: None,
        records: None,
    };
    let Some(task) = stored(tree, id, path) else {
        return row;
    };
    row.stream = registration
        .streams
        .iter()
        .find(|stream| stream.id == task.target)
        .map(|stream| stream.name.clone());
    row.records = task.records.as_ref().map(Vec::len);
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
    if row.state == State::Active {
        row.since = row.claimed_at;
    }
    row
}

/// When each Task was created, from the metadata commit that says so.
fn created(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    wanted: usize,
) -> StoreResult<HashMap<String, i64>> {
    let mut times = HashMap::new();
    let mut next = Some(tip);
    while let Some(id) = next.filter(|_| times.len() < wanted) {
        // A shallow fetch leaves the older commits out: their Tasks have no known creation time.
        let Ok(commit) = repo.find_commit(id) else {
            break;
        };
        let message = commit.message_raw()?.to_string();
        if let Some(task) = message.trim_end().strip_prefix("Create Task ") {
            times.insert(task.to_owned(), commit.time()?.seconds);
        }
        next = commit.parent_ids().next().map(|parent| parent.detach());
    }
    Ok(times)
}
