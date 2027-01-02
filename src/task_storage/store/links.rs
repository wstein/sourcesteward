//! The links between Tasks and work items, and the title of a Task.
//!
//! A Task names its items by ID and by the repository that keeps them. `task-items/<Task ID>.json` holds the version
//! of each item as it was when the Task started on it, so that a later change of its text is shown. An item whose
//! place cannot be read keeps its ID and is unknown.
use super::source::{self, Place};
use super::start::{task_path, task_snapshot, Claim, TaskSnapshot};
use super::work_items::{self, Item};
use super::*;
use crate::task_storage::{Lifecycle, Scope, Task, WorkItemRef};
use crate::work_item::domain;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

#[derive(Default, Serialize, Deserialize)]
struct Read {
    schema_version: u64,
    items: BTreeMap<String, u64>,
}

fn read_path(task: &str) -> String {
    format!("task-items/{task}.json")
}

fn read_versions(tree: &gix::Tree<'_>, task: &str) -> StoreResult<Read> {
    let path = read_path(task);
    if tree.lookup_entry_by_path(&path)?.is_none() {
        return Ok(Read {
            schema_version: 1,
            ..Read::default()
        });
    }
    let read: Read = serde_json::from_slice(&blob(tree, &path)?)?;
    if read.schema_version != 1 {
        return Err("unsupported record of the work item versions".into());
    }
    Ok(read)
}

fn write(task: &str, read: &Read) -> Result<(String, Vec<u8>)> {
    Ok((read_path(task), serde_json::to_vec(read).map_err(failure)?))
}

/// The warnings for a Task that starts to work on this item.
fn gaps(item: &Item) -> impl Iterator<Item = String> + '_ {
    domain::missing_sections(item.fields.kind, &item.description)
        .into_iter()
        .map(|section| {
            format!(
                "{} has no section {section}",
                domain::reference(item.number)
            )
        })
}

/// Whether any Task names an item of this repository, including Tasks that have not started.
pub(super) fn any(tree: &gix::Tree<'_>, repository: Id) -> Result<bool> {
    for (id, _) in super::read::files(tree).map_err(refusal)? {
        let raw = blob(tree, &task_path(&id)?).map_err(refusal)?;
        let document = Document::read(&raw).map_err(refusal)?;
        let Entry::Task(task) = document.entry().map_err(refusal)? else {
            return Err(Error::preflight("expected a Task in the metadata"));
        };
        if task
            .items
            .iter()
            .any(|item| item.scope == Scope::Repository(repository))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// For a start: what to remember of the linked items, and what they lack. Never a reason to refuse the start.
pub(super) fn at_start(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    tree: &gix::Tree<'_>,
    id: &str,
    task: &Task,
) -> Result<(Option<(String, Vec<u8>)>, Vec<String>)> {
    if task.items.is_empty() {
        return Ok((None, Vec::new()));
    }
    let place = source::place(repo, tip)?;
    let items = place.as_ref().ok().and_then(|place| place.tree().ok());
    let mut read = read_versions(tree, id).map_err(refusal)?;
    let mut warnings = Vec::new();
    warnings.extend(place.as_ref().err().cloned());
    let index = items.as_ref().map(work_items::index).unwrap_or_default();
    for linked in &task.items {
        let found = found(place.as_ref().ok(), items.as_ref(), &index, linked);
        match found {
            Some(item) => {
                warnings.extend(gaps(&item));
                read.items.insert(item.fields.id, item.fields.version);
            }
            None => warnings.push(format!("work item {} cannot be read", key(linked.item))),
        }
    }
    Ok((Some(write(id, &read)?), warnings))
}

/// The current version of a linked item, where its place is read and holds it.
fn found(
    place: Option<&Place>,
    items: Option<&gix::Tree<'_>>,
    index: &HashMap<String, u32>,
    linked: &WorkItemRef,
) -> Option<Item> {
    let here = linked.scope == Scope::Repository(place?.repository);
    here.then(|| work_items::by_id(items?, index, &key(linked.item)))?
}

/// One linked item of a Task, as far as it can be read.
#[derive(Debug, Serialize)]
pub(crate) struct Linked {
    pub scope: &'static str,
    pub scope_id: String,
    pub id: String,
    pub work_item: Option<String>,
    pub title: Option<String>,
    /// The version the Task started on, or was linked to after its start.
    pub read_version: Option<u64>,
    pub current_version: Option<u64>,
    /// Whether title, kind or description differ from the version read; absent where that is not known, and for a
    /// Task that has ended.
    pub changed: Option<bool>,
}

pub(super) fn linked(
    place: Option<&Place>,
    tree: &gix::Tree<'_>,
    id: &str,
    task: &Task,
) -> Vec<Linked> {
    let items = place.and_then(|place| place.tree().ok());
    let read = read_versions(tree, id).ok();
    let open = task.lifecycle == Lifecycle::Open;
    let index = items.as_ref().map(work_items::index).unwrap_or_default();
    task.items
        .iter()
        .map(|linked| {
            let (scope, owner) = match linked.scope {
                Scope::Repository(id) => ("repository", id),
                Scope::Workspace(id) => ("workspace", id),
            };
            let item_id = key(linked.item);
            let current = found(place, items.as_ref(), &index, linked);
            let read_version = read.as_ref().and_then(|r| r.items.get(&item_id).copied());
            let changed = current.as_ref().filter(|_| open).and_then(|current| {
                let old = work_items::at(items.as_ref()?, current, read_version?)?;
                Some(
                    old.fields.title != current.fields.title
                        || old.fields.kind != current.fields.kind
                        || old.description != current.description,
                )
            });
            Linked {
                scope,
                scope_id: key(owner),
                id: item_id,
                work_item: current.as_ref().map(|item| domain::reference(item.number)),
                title: current.as_ref().map(|item| item.fields.title.clone()),
                read_version,
                current_version: current.as_ref().map(|item| item.fields.version),
                changed,
            }
        })
        .collect()
}

/// The linked items of one Task, from the metadata as it is now or at `tip`.
pub(crate) fn of_task(tip: Option<gix::ObjectId>, id: &str) -> Result<Vec<Linked>> {
    let repo = work_items::reading()?;
    let tip = match tip {
        Some(tip) => tip,
        None => work_items::registered_tip(&repo)?,
    };
    let tree = work_items::tree_at(&repo, tip)?;
    let task = task_snapshot(&repo, id, &task_path(id)?)?.task;
    let place = source::place(&repo, tip)?.ok();
    Ok(linked(place.as_ref(), &tree, id, &task))
}

/// The links to work items given by number, for a new Task.
pub(crate) fn resolve(numbers: &[u32]) -> Result<Vec<WorkItemRef>> {
    if numbers.is_empty() {
        return Ok(Vec::new());
    }
    let place = work_items::kept(work_items::reading()?)?;
    let tree = work_items::tree_at(&place.repo, place.tip)?;
    let mut found: Vec<WorkItemRef> = Vec::new();
    for &number in numbers {
        let linked = WorkItemRef {
            scope: Scope::Repository(place.repository),
            item: existing_item(&tree, number)?,
        };
        if !found.contains(&linked) {
            found.push(linked);
        }
    }
    Ok(found)
}

/// The item of a number that is to be linked: a missing one is to be created first.
fn existing_item(tree: &gix::Tree<'_>, number: u32) -> Result<Id> {
    let reference = domain::reference(number);
    if !work_items::numbers(tree)?.contains(&number) {
        return Err(Error::preflight(format!(
            "no work item {reference}; create it first: stw wi create TITLE --number {reference}"
        )));
    }
    item_id(tree, number)
}

fn item_id(tree: &gix::Tree<'_>, number: u32) -> Result<Id> {
    let reference = domain::reference(number);
    work_items::parse_id(&work_items::id_of(tree, number)?)
        .ok_or_else(|| Error::preflight(format!("unreadable work item {reference}")))
}

pub(crate) enum Edit {
    Title(String),
    Link(u32),
    Unlink(Target),
}

/// An item by its number, or by its ID where the place that knows the number cannot be read.
pub(crate) enum Target {
    Number(u32),
    Id(String),
}

pub(crate) struct Edited {
    pub changed: bool,
    pub warnings: Vec<String>,
}

/// A planned Task is open to every named caller, a claimed one to its holder and a finished one to the author of its
/// finish, or to whoever took it over. A Task that has ended stays as it is.
fn allowed(
    repo: &gix::Repository,
    snapshot: &TaskSnapshot<'_>,
    id: &str,
    actor: &str,
) -> Result<()> {
    match snapshot.task.lifecycle {
        Lifecycle::Open => {}
        Lifecycle::Landed => {
            return Err(Error::preflight(format!(
                "Task {id} has landed and stays as it is"
            )))
        }
        Lifecycle::Abandoned => {
            return Err(Error::preflight(format!(
                "Task {id} is abandoned and stays as it is"
            )))
        }
    }
    let claim = format!("claims/{id}.json");
    let tree = &snapshot.tree;
    if tree
        .lookup_entry_by_path(claim.as_str())
        .map_err(refusal)?
        .is_some()
    {
        let claim: Claim =
            serde_json::from_slice(&blob(tree, &claim).map_err(refusal)?).map_err(refusal)?;
        if claim.actor != actor {
            return Err(Error::preflight(format!(
                "Task {id} is claimed by {}",
                claim.actor
            )));
        }
    } else if snapshot.task.base.is_some() {
        let evidence = super::save::read_finished(repo, tree, snapshot.old, id, None)?;
        match super::take::holders_of(tree, id)? {
            Some(holders) if holders.holder != actor => {
                return Err(Error::preflight(format!(
                    "Task {id} was taken over by {}; only the holder can change it",
                    holders.holder
                )))
            }
            Some(_) => {}
            None if evidence.finish.actor != actor => {
                return Err(Error::preflight(format!(
                    "Task {id} was finished by {}; only the author can change it",
                    evidence.finish.actor
                )))
            }
            None => {}
        }
    }
    Ok(())
}

/// Change one Task under its lock. The Records, saved Revisions and the evidence of a finish do not depend on its
/// title or links.
pub(crate) fn edit(id: &str, change: &Edit) -> Result<Edited> {
    let path = task_path(id)?;
    let actor = crate::change::claim::claim_agent(None)?;
    if actor == "unknown" {
        return Err(Error::preflight("set STW_ACTOR to change a Task"));
    }
    let repo = open()?;
    let _lock = crate::change::native_task::lock_task(&std::env::current_dir()?, id)?;
    for attempt in 0..32 {
        let snapshot = task_snapshot(&repo, id, &path)?;
        allowed(&repo, &snapshot, id, &actor)?;
        let TaskSnapshot {
            old,
            tree,
            mut task,
            ..
        } = snapshot;
        let started = task.base.is_some();
        let mut writes = Vec::new();
        let mut warnings = Vec::new();
        let message = match change {
            Edit::Title(title) => {
                if task.title == *title {
                    return Ok(unchanged());
                }
                task.title.clone_from(title);
                format!("Set the title of Task {id}")
            }
            Edit::Link(number) => {
                let place = work_items::kept(repo.clone())?;
                let items = work_items::tree_at(&place.repo, place.tip)?;
                let item = existing_item(&items, *number)?;
                let linked = WorkItemRef {
                    scope: Scope::Repository(place.repository),
                    item,
                };
                let known = task.items.contains(&linked);
                if !known {
                    task.items.push(linked);
                }
                if started {
                    // Linking again says: the current version is the one the Task now works on.
                    let index = work_items::index(&items);
                    let current =
                        work_items::by_id(&items, &index, &key(item)).ok_or_else(|| {
                            Error::preflight(format!(
                                "unreadable work item {}",
                                domain::reference(*number)
                            ))
                        })?;
                    let mut read = read_versions(&tree, id).map_err(refusal)?;
                    let before = read.items.insert(key(item), current.fields.version);
                    if known && before == Some(current.fields.version) {
                        return Ok(unchanged());
                    }
                    warnings.extend(gaps(&current));
                    writes.push(write(id, &read)?);
                } else if known {
                    return Ok(unchanged());
                }
                format!("Link Task {id} to {}", domain::reference(*number))
            }
            Edit::Unlink(target) => {
                let (item, name) = match target {
                    Target::Number(number) => {
                        let resolve = || -> Result<Id> {
                            let place = work_items::kept(repo.clone())?;
                            let items = work_items::tree_at(&place.repo, place.tip)?;
                            item_id(&items, *number)
                        };
                        let item = resolve().map_err(|why| Error::preflight(format!(
                            "{why}; read the linked item IDs with stw task links {id}; then remove the intended link by ID: stw task link remove {id} --wi ITEM_ID"
                        )))?;
                        (item, domain::reference(*number))
                    }
                    Target::Id(text) => (
                        work_items::parse_id(text)
                            .ok_or_else(|| Error::preflight("expected a work item or its ID"))?,
                        text.clone(),
                    ),
                };
                let before = task.items.len();
                task.items.retain(|linked| linked.item != item);
                if task.items.len() == before {
                    return Ok(unchanged());
                }
                let mut read = read_versions(&tree, id).map_err(refusal)?;
                if read.items.remove(&key(item)).is_some() {
                    writes.push(write(id, &read)?);
                }
                format!("Unlink Task {id} from {name}")
            }
        };
        writes.push((path.clone(), Entry::Task(task).bytes().map_err(refusal)?));
        if publish(&repo, Some(old), &tree, writes, &message)? {
            return Ok(Edited {
                changed: true,
                warnings,
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(&repo))
}

fn unchanged() -> Edited {
    Edited {
        changed: false,
        warnings: Vec::new(),
    }
}

/// Links of one Task for a read-only server; its repository is explicit.
pub(crate) fn in_repository(dir: &std::path::Path, id: &str) -> Result<Vec<Linked>> {
    let repo = crate::repo::open_isolated(dir).map_err(refusal)?;
    let tip = work_items::registered_tip(&repo)?;
    let tree = work_items::tree_at(&repo, tip)?;
    let task = task_snapshot(&repo, id, &task_path(id)?)?.task;
    let place = source::place(&repo, tip)?.ok();
    Ok(linked(place.as_ref(), &tree, id, &task))
}
