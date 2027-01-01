//! Every Task of one repository with its derived state. Reads only, from one metadata tree.
use super::proof::{self, Inputs, Proofs};
use super::start::Claim;
use super::walk::walk;
use super::*;
use crate::task::checkout;
use crate::task::domain::{self, Life};
use crate::task_storage::{Lifecycle, Task as Stored};
use std::collections::{BTreeMap, HashMap};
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
    /// The registered Streams: name and branch, the default one first.
    pub streams: Vec<(String, String)>,
    /// How many metadata commits this answer had to read.
    pub walked: usize,
    /// How many finished Tasks were verified and how many commits were read to say what is reachable.
    pub verified: usize,
    pub reached: usize,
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
    /// Of an open Task: whether its base is on the local Stream; absent when the history cannot be read to its end.
    pub base_on_stream: Option<bool>,
    /// Of an open Task: the Task it stands on, the one whose Record its base is, or for a base on the Stream the
    /// nearest one below it.
    pub stands_on: Option<String>,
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

/// How far back activity is read.
const ACTIVITY_SECONDS: i64 = 3600;

/// `None` in a repository that `stw init` has not registered.
pub fn tasks(dir: &Path) -> Result<Option<Overview>> {
    let repo = crate::repo::discover::discover(dir)
        .ok_or_else(|| Error::preflight("not a Git repository"))?;
    let mut repo = crate::repo::open_isolated(repo.git_dir()).map_err(refusal)?;
    // The large folders are read once per finished Task by its verification: keep them decoded.
    repo.object_cache_size_if_unset(32 * 1024 * 1024);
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
    // Each folder is read once: looking up every Task by its path reads them again for each.
    let claims = claim_files(&tree).map_err(refusal)?;
    let finished = folders(&tree, "finished").map_err(refusal)?;
    let revisions = folders(&tree, "revisions").map_err(refusal)?;
    let registry = ["layout.cbor", "repository.cbor", "streams"].map(|name| {
        let entry = tree.lookup_entry_by_path(name).ok().flatten();
        entry.map(|entry| entry.object_id())
    });
    let files = files(&tree).map_err(refusal)?;
    let mut counted = Counted::default();
    let tasks = proof::with(&repo, |known| {
        let (read_commits, started_over) = known.state.follow(&repo, tip, &known.shallow);
        counted.reached += read_commits;
        if started_over {
            known.finished.clear();
        }
        // One walk per Stream tells for all Records whether they are on it.
        for stream in &state.streams {
            let reach = known.streams.entry(stream.branch.clone()).or_default();
            match crate::repo::resolve(&repo, &stream.branch) {
                Some(tip) => counted.reached += reach.follow(&repo, tip, &known.shallow).0,
                None => *reach = Default::default(),
            }
        }
        let look = Look {
            repo: &repo,
            tree: &tree,
            registration: &state,
        };
        let mut tasks = BTreeMap::new();
        for (id, file) in files {
            let claim = claims.get(&id).copied();
            let inputs = Inputs {
                task: file,
                finished: finished.get(&id).copied(),
                revisions: revisions.get(&id).copied(),
                registry,
            };
            let row = look.read(known, &mut counted, &id, inputs, claim);
            tasks.insert(id, row);
        }
        stand(&repo, known, &mut tasks);
        tasks
    });
    let mut tasks: BTreeMap<String, Task> = tasks;
    let now = gix::date::Time::now_local_or_utc().seconds;
    let ids: Vec<&str> = tasks.keys().map(String::as_str).collect();
    let (history, walked) = walk(&repo, tip, &ids, now - ACTIVITY_SECONDS).map_err(refusal)?;
    for (id, time) in history.changed {
        if let Some(task) = tasks.get_mut(&id) {
            if matches!(task.state, State::Landed | State::Abandoned) {
                task.ended_at = Some(time);
            }
        }
    }
    // A finished Task says itself when it was finished.
    for task in tasks.values_mut() {
        if task.state == State::Finished {
            task.ended_at = task.since;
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
        streams: {
            let mut streams: Vec<_> = state.streams.iter().collect();
            streams.sort_by_key(|stream| Some(stream.id) != state.default_stream);
            (streams.into_iter())
                .map(|stream| (stream.name.clone(), stream.branch.clone()))
                .collect()
        },
        walked,
        verified: counted.verified,
        reached: counted.reached,
    }))
}

/// How far below its base the Task that a Task stands on is looked for.
const BELOW: usize = 200;

/// Says of each open Task which one it stands on.
fn stand(repo: &gix::Repository, known: &mut Proofs, tasks: &mut BTreeMap<String, Task>) {
    let mut owners = HashMap::new();
    for task in tasks.values() {
        owners.extend(task.history.iter().map(|record| (*record, task.id.clone())));
    }
    for task in tasks.values_mut() {
        let open = !matches!(task.state, State::Landed | State::Abandoned);
        let Some(base) = task.base.filter(|_| open) else {
            continue;
        };
        task.stands_on = owners.get(&base).cloned();
        if task.stands_on.is_some() || task.base_on_stream != Some(true) {
            continue;
        }
        let chain = known.below.entry(base).or_insert_with(|| {
            let mut chain = vec![base];
            while chain.len() < BELOW {
                let last = chain[chain.len() - 1];
                let parent = (repo.find_commit(last).ok())
                    .filter(|_| !known.shallow.contains(&last))
                    .and_then(|commit| commit.parent_ids().next().map(|id| id.detach()));
                let Some(parent) = parent else { break };
                chain.push(parent);
            }
            chain
        });
        task.stands_on = (chain.iter())
            .filter_map(|commit| owners.get(commit))
            .find(|owner| **owner != task.id)
            .cloned();
    }
}

/// The folders below `name`, by their name.
fn folders(tree: &gix::Tree<'_>, name: &str) -> StoreResult<HashMap<String, gix::ObjectId>> {
    let Some(folder) = tree.lookup_entry_by_path(name)? else {
        return Ok(HashMap::new());
    };
    let folder = folder.object()?.try_into_tree()?;
    let mut found = HashMap::new();
    for entry in folder.iter() {
        let entry = entry?;
        found.insert(entry.filename().to_string(), entry.object_id());
    }
    Ok(found)
}

#[derive(Default)]
struct Counted {
    verified: usize,
    reached: usize,
}

/// What every row of one look is read from.
struct Look<'a, 'repo> {
    repo: &'repo gix::Repository,
    tree: &'a gix::Tree<'repo>,
    registration: &'a Registration,
}

/// A file of the metadata tree; `None` where it is not a regular one.
pub(super) type File = Option<gix::ObjectId>;

/// The names and files of a folder.
fn entries(tree: &gix::Tree<'_>) -> StoreResult<Vec<(String, File)>> {
    let mut found = vec![];
    for entry in tree.iter() {
        let entry = entry?;
        let file = (entry.mode().kind() == EntryKind::Blob).then(|| entry.object_id());
        found.push((entry.filename().to_string(), file));
    }
    Ok(found)
}

/// ID and file of every Task.
fn files(tree: &gix::Tree<'_>) -> StoreResult<Vec<(String, File)>> {
    let Some(tasks) = tree.lookup_entry_by_path("tasks")? else {
        return Ok(vec![]);
    };
    let mut files = vec![];
    for shard in tasks.object()?.try_into_tree()?.iter() {
        for (name, file) in entries(&shard?.object()?.try_into_tree()?)? {
            if let Some(id) = name.strip_suffix(".cbor") {
                files.push((id.to_owned(), file));
            }
        }
    }
    Ok(files)
}

/// The claim files by Task ID.
fn claim_files(tree: &gix::Tree<'_>) -> StoreResult<HashMap<String, File>> {
    let Some(claims) = tree.lookup_entry_by_path("claims")? else {
        return Ok(HashMap::new());
    };
    let entries = entries(&claims.object()?.try_into_tree()?)?;
    Ok(entries
        .into_iter()
        .filter_map(|(name, file)| Some((name.strip_suffix(".json")?.to_owned(), file)))
        .collect())
}

fn data(repo: &gix::Repository, file: File) -> StoreResult<Vec<u8>> {
    let file = file.ok_or("expected regular metadata file")?;
    Ok(repo.find_object(file)?.try_into_blob()?.data.clone())
}

fn stored(repo: &gix::Repository, id: &str, file: File) -> Option<Stored> {
    let raw = data(repo, file).ok()?;
    match Document::read(&raw).ok()?.entry() {
        Ok(Entry::Task(task)) if key(task.id) == id => Some(task.clone()),
        _ => None,
    }
}

/// `Err` for a claim that cannot be trusted, `Ok(None)` for no claim.
pub(super) fn claim_of(
    repo: &gix::Repository,
    id: &str,
    file: Option<File>,
) -> StoreResult<Option<Claim>> {
    let Some(file) = file else {
        return Ok(None);
    };
    let claim: Claim = serde_json::from_slice(&data(repo, file)?)?;
    if claim.task != id {
        return Err("claim of another Task".into());
    }
    Ok(Some(claim))
}

impl Look<'_, '_> {
    fn read(
        &self,
        known: &mut Proofs,
        counted: &mut Counted,
        id: &str,
        inputs: Inputs,
        claim: Option<File>,
    ) -> Task {
        let (repo, registration) = (self.repo, self.registration);
        let file = inputs.task;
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
            base_on_stream: None,
            stands_on: None,
            recorded: None,
            recorded_at: None,
            ended_at: None,
            on_stream: false,
            author: None,
            activity: Vec::new(),
        };
        let Some(task) = stored(repo, id, file) else {
            return row;
        };
        let at = (registration.streams.iter()).position(|stream| stream.id == task.target);
        let stream = at.map(|at| &registration.streams[at]);
        row.stream = stream.map(|stream| stream.name.clone());
        row.branch = stream.map(|stream| stream.branch.clone());
        row.records = task.records.as_ref().map(Vec::len);
        let records: Vec<gix::ObjectId> = (task.records.iter().flatten())
            .filter_map(|record| gix::ObjectId::from_hex(record.hex().as_bytes()).ok())
            .collect();
        row.base = (task.base).and_then(|base| gix::ObjectId::from_hex(base.hex().as_bytes()).ok());
        row.recorded = records.last().copied().or(row.base);
        if let Some(file) = file {
            let (recorded_at, author) = known.records.get(&file).copied().unwrap_or_else(|| {
                let recorded_at = records.last().and_then(|record| {
                    let commit = repo.find_commit(*record).ok()?;
                    Some(commit.time().ok()?.seconds)
                });
                let found = (recorded_at, author(repo, &records));
                // A time that could not be read is asked for again.
                if recorded_at.is_some() || records.is_empty() {
                    known.records.insert(file, found);
                }
                found
            });
            (row.recorded_at, row.author) = (recorded_at, author);
        }
        row.predecessor = task.predecessor.as_ref().map(|before| key(before.task));
        row.on_stream = stream
            .and_then(|stream| known.streams.get(&stream.branch))
            .is_some_and(|reach| {
                !records.is_empty() && records.iter().all(|record| reach.commits.contains(record))
            });
        row.history = records;
        if task.lifecycle == Lifecycle::Open {
            let reach = stream.and_then(|stream| known.streams.get(&stream.branch));
            row.base_on_stream = row.base.zip(reach).and_then(|(base, reach)| {
                let found = reach.commits.contains(&base);
                (found || reach.complete() && known.shallow.is_empty()).then_some(found)
            });
        }
        let has_base = task.base.is_some();
        row.title = Some(task.title);
        let life = match task.lifecycle {
            Lifecycle::Open => Life::Open,
            Lifecycle::Landed => Life::Landed,
            Lifecycle::Abandoned => Life::Abandoned,
        };
        let Ok(claim) = claim_of(repo, id, claim) else {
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
            let same = known.finished.get(id).filter(|(seen, ..)| {
                *seen == inputs
                    && [inputs.finished, inputs.revisions]
                        .into_iter()
                        .flatten()
                        .all(|folder| proof::intact(repo, folder))
            });
            let found = match same {
                Some((_, actor, at)) => Some((actor.clone(), *at)),
                None => {
                    counted.verified += 1;
                    let state = &known.state.commits;
                    let protected = |head| Ok(state.contains(&head));
                    let found = super::save::verified_finished(repo, self.tree, &protected, id)
                        .map(|finish| (finish.actor, finish.at));
                    // Only a success is kept, so a Task that cannot be read is checked again at the next look. A Record
                    // lost after that success is not noticed by a running server.
                    match &found {
                        Some((actor, at)) => {
                            let proven = (inputs, actor.clone(), *at);
                            known.finished.insert(id.to_owned(), proven);
                        }
                        None => {
                            known.finished.remove(id);
                        }
                    }
                    found
                }
            };
            if let Some((actor, at)) = found {
                row.state = State::Finished;
                row.finished_by = Some(actor);
                row.since = Some(at);
            }
        }
        if row.state == State::Active {
            row.since = row.claimed_at;
        }
        row
    }
}

/// From the youngest Record that names a known co-author; the newest fifty are asked.
fn author(repo: &gix::Repository, records: &[gix::ObjectId]) -> Option<Tool> {
    records.iter().rev().take(50).find_map(|record| {
        let commit = repo.find_commit(*record).ok()?;
        let message = commit.message_raw().ok()?.to_string();
        Tool::of_message(&message)
    })
}
