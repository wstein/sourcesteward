//! Every Task of one repository with its derived state. Reads only, from one metadata tree.
use super::proof::{self, Inputs, Proofs};
use super::start::Claim;
use super::walk::walk;
use super::*;
use crate::task::checkout;
use crate::task::domain::{self, Life};
use crate::task::work;
use crate::task_storage::{Lifecycle, Task as Stored};
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

pub use crate::task::domain::State;
use crate::task::domain::Tool;

#[derive(Debug, PartialEq, Eq)]
pub struct Overview {
    /// Immutable metadata snapshot used for this view.
    pub state_tip: gix::ObjectId,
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
        stand(&repo, known, &state, &mut tasks);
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
        state_tip: tip,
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

/// A batch of copied Record checks, with counters kept only for regression tests.
struct CopyBatch {
    results: HashMap<String, Option<bool>>,
    #[cfg(test)]
    walks: usize,
    #[cfg(test)]
    examined: usize,
    #[cfg(test)]
    requested: usize,
}

/// Reuse the Stream reachability read by `tasks`: examine each Stream once for the selected Tasks.
pub(crate) fn copy_observations(
    view: &Overview,
    selected: Option<&str>,
    deadline: std::time::Instant,
) -> HashMap<String, Option<bool>> {
    let fallback = || {
        view.tasks
            .iter()
            .filter(|task| selected.is_none_or(|id| id == task.id))
            .filter(|task| {
                task.state == State::Finished && !task.on_stream && !task.history.is_empty()
            })
            .map(|task| (task.id.clone(), None))
            .collect()
    };
    let Ok(mut repo) = crate::repo::open(&view.root) else {
        return fallback();
    };
    repo.object_cache_size_if_unset(32 * 1024 * 1024);
    proof::with(&repo, |known| {
        // A replaced history invalidates this cache. Without a completed reachability reading, say unknown.
        copy_observations_from(&repo, known, &view.tasks, selected, deadline).results
    })
}

fn copy_observations_from(
    repo: &gix::Repository,
    known: &Proofs,
    tasks: &[Task],
    selected: Option<&str>,
    deadline: std::time::Instant,
) -> CopyBatch {
    use std::collections::{HashMap, HashSet};
    struct Wanted<'a> {
        task: &'a Task,
        base: gix::ObjectId,
        authors: HashSet<work::Author>,
        patches: HashSet<gix::ObjectId>,
    }
    let mut batch = CopyBatch {
        results: HashMap::new(),
        #[cfg(test)]
        walks: 0,
        #[cfg(test)]
        examined: 0,
        #[cfg(test)]
        requested: 0,
    };
    let mut streams: BTreeMap<&str, Vec<Wanted<'_>>> = BTreeMap::new();
    for task in tasks
        .iter()
        .filter(|task| selected.is_none_or(|id| id == task.id))
    {
        if task.state != State::Finished || task.on_stream || task.history.is_empty() {
            continue;
        }
        #[cfg(test)]
        {
            batch.requested += 1;
        }
        batch.results.insert(task.id.clone(), None);
        if std::time::Instant::now() >= deadline {
            continue;
        }
        let (Some(branch), Some(base)) = (task.branch.as_deref(), task.base) else {
            continue;
        };
        let mut authors = HashSet::new();
        let mut patches = HashSet::new();
        let mut valid = true;
        let mut empty = false;
        for record in &task.history {
            if std::time::Instant::now() >= deadline {
                valid = false;
                break;
            }
            let Some(author) = work::written(repo, *record) else {
                valid = false;
                break;
            };
            match crate::patch_id::commit_patch_id(repo, *record) {
                Ok(Some(patch)) => {
                    authors.insert(author);
                    patches.insert(patch);
                }
                Ok(None) => {
                    empty = true;
                    break;
                }
                Err(_) => {
                    valid = false;
                    break;
                }
            }
        }
        if empty {
            batch.results.insert(task.id.clone(), Some(false));
        }
        if valid && !empty {
            streams.entry(branch).or_default().push(Wanted {
                task,
                base,
                authors,
                patches,
            });
        }
    }
    for (branch, wanted) in streams {
        let Some(reach) = known.streams.get(branch) else {
            continue;
        };
        #[cfg(test)]
        {
            batch.walks += 1;
        }
        let mut uncertain =
            !reach.complete() || known.shallow.iter().any(|id| reach.commits.contains(id));
        let authors: HashSet<_> = wanted
            .iter()
            .flat_map(|task| task.authors.iter().cloned())
            .collect();
        let mut candidates: HashMap<work::Author, HashMap<gix::ObjectId, Vec<gix::ObjectId>>> =
            HashMap::new();
        for id in &reach.commits {
            if std::time::Instant::now() >= deadline {
                uncertain = true;
                break;
            }
            #[cfg(test)]
            {
                batch.examined += 1;
            }
            let Some(author) = work::written(repo, *id) else {
                uncertain = true;
                continue;
            };
            if !authors.contains(&author) {
                continue;
            }
            match crate::patch_id::commit_patch_id(repo, *id) {
                Ok(Some(patch)) => candidates
                    .entry(author)
                    .or_default()
                    .entry(patch)
                    .or_default()
                    .push(*id),
                Ok(None) => {}
                Err(_) => uncertain = true,
            }
        }
        for task in wanted {
            let mut left = task.patches;
            let mut incomplete = uncertain;
            for author in &task.authors {
                let Some(by_patch) = candidates.get(author) else {
                    continue;
                };
                left.retain(|patch| {
                    let Some(ids) = by_patch.get(patch) else {
                        return true;
                    };
                    for id in ids {
                        if std::time::Instant::now() >= deadline {
                            incomplete = true;
                            break;
                        }
                        if *id == task.base {
                            continue;
                        }
                        // `tip ^base` includes a merged side branch as long as
                        // the candidate is not already reachable from base.
                        match crate::repo::is_ancestor(repo, *id, task.base) {
                            Ok(false) => return false,
                            Ok(true) => {}
                            Err(_) => incomplete = true,
                        }
                    }
                    true
                });
            }
            let found = if left.is_empty() {
                Some(true)
            } else if incomplete {
                None
            } else {
                Some(false)
            };
            batch.results.insert(task.task.id.clone(), found);
        }
    }
    batch
}

/// Details read from the same immutable metadata snapshot as an overview.
#[derive(Debug)]
pub(crate) struct Details {
    pub items: Vec<super::links::Linked>,
    /// Unknown when any part of the revision index cannot be verified.
    pub revisions: Option<Vec<String>>,
    /// Everyone who has held the Task, the one who may work on it now last. Unknown when the record is unreadable.
    pub contributors: Option<Vec<String>>,
    /// Who abandoned the Task and why, while it is abandoned.
    pub abandoned: Option<serde_json::Value>,
    /// The checkout HEAD retained at abandonment, when recorded by this version.
    pub kept_head: Option<gix::ObjectId>,
}

pub(crate) fn details(view: &Overview, selected: Option<&str>) -> HashMap<String, Details> {
    let Some((repo, tree_id)) = crate::repo::open(&view.root).ok().and_then(|repo| {
        let tree_id = repo
            .find_commit(view.state_tip)
            .ok()?
            .tree_id()
            .ok()?
            .detach();
        Some((repo, tree_id))
    }) else {
        return HashMap::new();
    };
    let Ok(tree) = repo.find_tree(tree_id) else {
        return HashMap::new();
    };
    // The place of the items is read once, and only to show a Task.
    let place = selected
        .and_then(|_| super::source::place(&repo, view.state_tip).ok())
        .and_then(|place| place.ok());
    let mut found = HashMap::new();
    for row in view
        .tasks
        .iter()
        .filter(|row| selected.is_none_or(|id| id == row.id))
    {
        if row.id.len() != 21
            || !row
                .id
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
        {
            continue;
        }
        let Some(task) = task_of(&tree, &row.id) else {
            continue;
        };
        // Items are read for the one Task that is shown; a list does not name them.
        let items = selected.map(|_| super::links::linked(place.as_ref(), &tree, &row.id, &task));
        let abandonment = super::abandon::abandonment_of(&tree, &row.id)
            .ok()
            .flatten();
        found.insert(
            row.id.clone(),
            Details {
                items: items.unwrap_or_default(),
                revisions: revision_names(&tree, &row.id, task.id),
                contributors: super::take::contributors(
                    &tree,
                    &row.id,
                    row.holder
                        .as_ref()
                        .or(row.finished_by.as_ref())
                        .or(abandonment.as_ref().map(|record| &record.actor)),
                )
                .ok(),
                kept_head: abandonment
                    .as_ref()
                    .and_then(|record| record.head.as_ref())
                    .and_then(|head| gix::ObjectId::from_hex(head.as_bytes()).ok()),
                abandoned: abandonment
                    .as_ref()
                    .map(|record| serde_json::json!({"by": record.actor, "reason": record.reason})),
            },
        );
    }
    found
}

/// The Task of this ID as its file holds it.
fn task_of(tree: &gix::Tree<'_>, id: &str) -> Option<crate::task_storage::Task> {
    let raw = blob(tree, &format!("tasks/{}/{id}.cbor", id.get(..2)?)).ok()?;
    let document = Document::read(&raw).ok()?;
    let Ok(Entry::Task(task)) = document.entry() else {
        return None;
    };
    (key(task.id) == id).then(|| task.clone())
}

/// The IDs of the Tasks that link the item with this ID. The items are not read.
pub(crate) fn linking(view: &Overview, place: Id, item: &str) -> Result<BTreeSet<String>> {
    let repo = crate::repo::open(&view.root)?;
    let tree = repo
        .find_commit(view.state_tip)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    let scope = crate::task_storage::Scope::Repository(place);
    Ok(view
        .tasks
        .iter()
        .filter(|row| {
            task_of(&tree, &row.id).is_some_and(|task| {
                let mut items = task.items.iter();
                items.any(|linked| linked.scope == scope && key(linked.item) == item)
            })
        })
        .map(|row| row.id.clone())
        .collect())
}

/// Check the numbered occurrences and manifests before naming them.
fn revision_names(tree: &gix::Tree<'_>, id: &str, task: Id) -> Option<Vec<String>> {
    let Some(last) = super::save::last_saved(tree, id, task).ok()? else {
        return Some(Vec::new());
    };
    let prefix = format!("revisions/{id}");
    let numbers = tree
        .lookup_entry_by_path(format!("{prefix}/numbers"))
        .ok()??
        .object()
        .ok()?
        .try_into_tree()
        .ok()?;
    let count = numbers.iter().try_fold(0u64, |count, entry| {
        entry.ok()?;
        count.checked_add(1)
    })?;
    if last.number > count {
        return None;
    }
    let mut previous = None;
    let mut names = Vec::new();
    for n in 1..=last.number {
        let raw = blob(tree, &format!("{prefix}/numbers/{n}.cbor")).ok()?;
        let document = Document::read(&raw).ok()?;
        let Entry::Number(number) = document.entry().ok()? else {
            return None;
        };
        if number.task != task || number.number != n {
            return None;
        }
        let raw = blob(
            tree,
            &format!("{prefix}/occurrences/{}.cbor", key(number.occurrence)),
        )
        .ok()?;
        let document = Document::read(&raw).ok()?;
        let Entry::Occurrence(occurrence) = document.entry().ok()? else {
            return None;
        };
        if occurrence.id != number.occurrence
            || occurrence.task != task
            || occurrence.previous != previous
        {
            return None;
        }
        let digest: String = occurrence
            .revision
            .digest
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let manifest = blob(tree, &format!("{prefix}/manifests/{digest}.cbor")).ok()?;
        occurrence.check_manifest(&manifest).ok()?;
        previous = Some(occurrence.id);
        names.push(format!("{id}/{n}"));
    }
    (previous == Some(last.occurrence)).then_some(names)
}

/// How many commits below its base are looked at for the Task that a Task stands on.
const BELOW: usize = 200;

/// Says of each open Task which one it stands on, where that is certain.
fn stand(
    repo: &gix::Repository,
    known: &mut Proofs,
    registration: &Registration,
    tasks: &mut BTreeMap<String, Task>,
) {
    let mut records = Records {
        owners: HashMap::new(),
        away: Vec::new(),
        written: None,
    };
    // What lies below a commit never changes: what is found there changes only with the Records.
    let mut fingerprint = DefaultHasher::new();
    known.shallow.len().hash(&mut fingerprint);
    for task in tasks.values() {
        let branch = (task.branch.as_deref())
            .or_else(|| registration.streams.first().map(|s| s.branch.as_str()));
        let reach = branch.and_then(|branch| known.streams.get(branch));
        for record in &task.history {
            records.owners.insert(*record, task.id.clone());
            // A commit of the Stream may be a copy of a Record that is not on it.
            let away = !reach.is_some_and(|reach| reach.commits.contains(record));
            (record, &task.id, away).hash(&mut fingerprint);
            if away {
                records.away.push((*record, task.id.clone()));
            }
        }
    }
    let fingerprint = fingerprint.finish();
    if known.nearest.0 != fingerprint {
        known.nearest = (fingerprint, HashMap::new());
    }
    for task in tasks.values_mut() {
        let open = !matches!(task.state, State::Landed | State::Abandoned);
        let Some(base) = task.base.filter(|_| open) else {
            continue;
        };
        task.stands_on = if task.base_on_stream == Some(true) {
            let key = (base, task.id.clone());
            match known.nearest.1.get(&key) {
                Some(found) => found.clone(),
                None => {
                    let found = records.nearest(repo, known, base, &task.id);
                    known.nearest.1.insert(key, found.clone());
                    found
                }
            }
        } else {
            // Off the Stream only a Record itself says whose it is.
            (records.owners.get(&base))
                .filter(|owner| **owner != task.id)
                .cloned()
        };
    }
}

/// Whose a commit is.
enum Owner {
    Nobody,
    Task(String),
    /// It may belong to a Task, and to which is not certain.
    Unclear,
}

struct Records {
    owners: HashMap<gix::ObjectId, String>,
    away: Vec<(gix::ObjectId, String)>,
    /// The Records of `away` by who wrote them, read when a commit of nobody is met.
    written: Option<HashMap<work::Author, Vec<(gix::ObjectId, String)>>>,
}

impl Records {
    /// A Record is its Task's. Else a commit with the author, author date and patch ID of a Record is a copy of it;
    /// one with the author and date but another patch may be a changed copy, or several squashed into one.
    fn owner(
        &mut self,
        repo: &gix::Repository,
        authors: &mut HashMap<gix::ObjectId, Option<work::Author>>,
        commit: gix::ObjectId,
        own: &str,
    ) -> Owner {
        if let Some(owner) = self.owners.get(&commit) {
            return match owner == own {
                true => Owner::Nobody,
                false => Owner::Task(owner.clone()),
            };
        }
        if self.away.is_empty() {
            return Owner::Nobody;
        }
        let mut author = |id| {
            let read = || work::written(repo, id);
            authors.entry(id).or_insert_with(read).clone()
        };
        let away = &self.away;
        let written = self.written.get_or_insert_with(|| {
            let mut written: HashMap<_, Vec<_>> = HashMap::new();
            for (record, task) in away {
                if let Some(author) = author(*record) {
                    let same = written.entry(author).or_default();
                    same.push((*record, task.clone()));
                }
            }
            written
        });
        let Some(same) = author(commit).and_then(|author| written.get(&author)) else {
            return Owner::Nobody;
        };
        let same: Vec<_> = same.iter().filter(|(_, task)| task != own).collect();
        // A merge or an empty commit has no patch ID and is no copy of anything.
        let Some(patch) = work::patch(repo, commit) else {
            return Owner::Nobody;
        };
        let mut copies: Vec<&String> = (same.iter())
            .filter(|(record, _)| work::patch(repo, *record) == Some(patch))
            .map(|(_, task)| task)
            .collect();
        copies.dedup();
        match copies[..] {
            [task] => Owner::Task(task.clone()),
            [] if same.is_empty() => Owner::Nobody,
            _ => Owner::Unclear,
        }
    }

    /// The Task of the youngest commit at or below `base` that has one, along all parents. `None` when no Task or
    /// more than one could be it, or the way is longer than is looked.
    fn nearest(
        &mut self,
        repo: &gix::Repository,
        known: &mut Proofs,
        base: gix::ObjectId,
        own: &str,
    ) -> Option<String> {
        let read = |known: &mut Proofs, id: gix::ObjectId| {
            if let Some(found) = known.below.get(&id) {
                return Some(found.clone());
            }
            let commit = repo.find_commit(id).ok()?;
            let parents = commit.parent_ids().map(|id| id.detach()).collect();
            let found = (commit.time().ok()?.seconds, parents);
            known.below.insert(id, found.clone());
            Some(found)
        };
        // Whether a commit lies below one that has a Task: nothing down there can be the nearest.
        let mut under = HashMap::from([(base, false)]);
        let mut next = BinaryHeap::from([(read(known, base)?.0, base)]);
        let mut found = Vec::new();
        let mut looked = 0;
        // On until no commit of its own is left to look at; with several found, also until it is known which of them
        // lies below another.
        let open = |found: &[(gix::ObjectId, Option<String>)],
                    under: &HashMap<gix::ObjectId, bool>| {
            found.iter().filter(|(id, _)| !under[id]).count() > 1
        };
        while next.iter().any(|(_, id)| !under[id]) || open(&found, &under) {
            let Some((_, id)) = next.pop() else { break };
            looked += 1;
            if looked > BELOW {
                return None;
            }
            let mut covered = under[&id];
            if !covered {
                match self.owner(repo, &mut known.authors, id, own) {
                    Owner::Nobody => {
                        // What a shallow clone left out could have a Task.
                        if known.shallow.contains(&id) {
                            return None;
                        }
                    }
                    Owner::Task(task) => {
                        found.push((id, Some(task)));
                        covered = true;
                    }
                    Owner::Unclear => {
                        found.push((id, None));
                        covered = true;
                    }
                }
            }
            for parent in read(known, id)?.1 {
                if known.shallow.contains(&id) {
                    break;
                }
                match under.get_mut(&parent) {
                    // Looked at before it was known to lie below: once more, for what is below it.
                    Some(seen) if covered && !*seen => {
                        *seen = true;
                        next.push((read(known, parent)?.0, parent));
                    }
                    Some(_) => {}
                    None => {
                        next.push((read(known, parent)?.0, parent));
                        under.insert(parent, covered);
                    }
                }
            }
        }
        let mut tasks: Vec<Option<String>> = (found.into_iter())
            // One that turned out to lie below another is not the nearest.
            .filter(|(id, _)| !under.get(id).copied().unwrap_or(false))
            .map(|(_, task)| task)
            .collect();
        tasks.sort();
        tasks.dedup();
        match &mut tasks[..] {
            [task] => task.take(),
            _ => None,
        }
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
pub(super) fn files(tree: &gix::Tree<'_>) -> StoreResult<Vec<(String, File)>> {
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
        if life == Life::Abandoned {
            row.worktree = super::abandon::abandonment_of(self.tree, id)
                .ok()
                .flatten()
                .and_then(|record| record.generation)
                .and_then(|generation| checkout::retained(repo, &format!("{id}-{generation}")));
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

#[cfg(test)]
pub(crate) mod copy_observation_tests {
    use super::*;
    use gix::objs::tree::EntryKind;
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    fn commit(
        repo: &gix::Repository,
        parent: Option<gix::ObjectId>,
        file: Option<&str>,
        when: i64,
    ) -> gix::ObjectId {
        let base = parent
            .map(|id| repo.find_commit(id).unwrap().tree_id().unwrap().detach())
            .unwrap_or(repo.empty_tree().id);
        let mut tree = repo.edit_tree(base).unwrap();
        if let Some(name) = file {
            let blob = repo.write_blob(b"contents\n").unwrap().detach();
            tree.upsert(name, EntryKind::Blob, blob).unwrap();
        }
        let sig = gix::actor::Signature {
            name: "Fixture".into(),
            email: "fixture@example.invalid".into(),
            time: gix::date::Time::new(when, 0),
        };
        repo.write_object(&gix::objs::Commit {
            tree: tree.write().unwrap().detach(),
            parents: parent.into_iter().collect(),
            author: sig.clone(),
            committer: sig,
            encoding: None,
            message: "fixture".into(),
            extra_headers: vec![],
        })
        .unwrap()
        .detach()
    }

    fn finished(id: &str, base: gix::ObjectId, record: gix::ObjectId) -> Task {
        Task {
            id: id.into(),
            title: Some(id.into()),
            state: State::Finished,
            stream: Some("main".into()),
            branch: Some("refs/heads/main".into()),
            holder: None,
            finished_by: None,
            worktree: None,
            created_at: None,
            claimed_at: None,
            since: None,
            records: Some(1),
            history: vec![record],
            predecessor: None,
            base: Some(base),
            base_on_stream: None,
            stands_on: None,
            recorded: Some(record),
            on_stream: false,
            author: None,
            recorded_at: None,
            ended_at: None,
            activity: Vec::new(),
        }
    }

    pub(crate) fn finished_for_test() -> Task {
        let oid = gix::ObjectId::from_hex(b"0000000000000000000000000000000000000000").unwrap();
        finished("task", oid, oid)
    }

    #[test]
    fn copied_record_on_a_merged_side_branch_is_above_the_task_base() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let root = commit(&repo, None, None, 1);
        let base = commit(&repo, Some(root), Some("base"), 2);
        let record = commit(&repo, Some(base), Some("record"), 3);
        let side_copy = commit(&repo, Some(root), Some("record"), 3);
        let past_copy = commit(&repo, Some(side_copy), Some("later"), 4);
        let sig = gix::actor::Signature {
            name: "Fixture".into(),
            email: "fixture@example.invalid".into(),
            time: gix::date::Time::new(4, 0),
        };
        let merge = repo
            .write_object(&gix::objs::Commit {
                tree: repo.find_commit(base).unwrap().tree_id().unwrap().detach(),
                parents: vec![base, side_copy].into(),
                author: sig.clone(),
                committer: sig,
                encoding: None,
                message: "merge".into(),
                extra_headers: vec![],
            })
            .unwrap()
            .detach();
        let mut known = Proofs::default();
        known
            .streams
            .entry("refs/heads/main".into())
            .or_default()
            .follow(&repo, merge, &HashSet::new());
        let tasks = [
            finished("above", base, record),
            finished("at-base", side_copy, record),
            finished("below-base", past_copy, record),
        ];
        let found = copy_observations_from(
            &repo,
            &known,
            &tasks,
            None,
            Instant::now() + Duration::from_secs(30),
        );
        assert_eq!(found.results["above"], Some(true));
        assert_eq!(found.results["at-base"], Some(false));
        assert_eq!(found.results["below-base"], Some(false));
    }

    #[test]
    fn copies_read_each_stream_once_and_only_the_selected_task() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let base = commit(&repo, None, None, 1);
        let noise = commit(&repo, Some(base), Some("noise"), 2);
        let record = commit(&repo, Some(base), Some("record"), 3);
        let copied = commit(&repo, Some(noise), Some("record"), 3);
        let tasks: Vec<_> = (0..3)
            .map(|n| finished(&format!("task-{n}"), base, record))
            .collect();
        let mut known = Proofs::default();
        let reach = known.streams.entry("refs/heads/main".into()).or_default();
        assert_eq!(reach.follow(&repo, copied, &HashSet::new()).0, 3);
        let all = copy_observations_from(
            &repo,
            &known,
            &tasks,
            None,
            Instant::now() + Duration::from_secs(30),
        );
        assert_eq!(all.walks, 1);
        assert_eq!(
            all.examined, 3,
            "each Stream commit is read once, not once per Task"
        );
        for task in &tasks {
            assert_eq!(all.results[&task.id], Some(true));
        }
        let one = copy_observations_from(
            &repo,
            &known,
            &tasks,
            Some("task-1"),
            Instant::now() + Duration::from_secs(30),
        );
        assert_eq!(one.requested, 1);
        assert_eq!(one.results.len(), 1);
        assert_eq!(one.results["task-1"], Some(true));
        let stopped = copy_observations_from(
            &repo,
            &known,
            &tasks,
            None,
            Instant::now() - Duration::from_secs(1),
        );
        for task in &tasks {
            assert_eq!(stopped.results[&task.id], None);
        }
    }
}

/// The Task IDs by (place ID, item ID), reading each Task once.
pub(crate) fn item_links(view: &Overview) -> Result<BTreeMap<(String, String), Vec<String>>> {
    let repo = crate::repo::open(&view.root)?;
    let tree = repo
        .find_commit(view.state_tip)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    let mut links: BTreeMap<(String, String), Vec<String>> = BTreeMap::new();
    for row in &view.tasks {
        let task =
            task_of(&tree, &row.id).ok_or_else(|| Error::preflight("cannot read Task links"))?;
        for item in task.items {
            if let crate::task_storage::Scope::Repository(place) = item.scope {
                links
                    .entry((key(place), key(item.item)))
                    .or_default()
                    .push(row.id.clone());
            }
        }
    }
    Ok(links)
}
