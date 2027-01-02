//! Work items in the metadata tree. A version is added and never rewritten:
//! `work-items/<ID>/<version>.json` holds the fields and `<version>.md` the description, so that an unchanged
//! description is one Git object. `work-item-numbers/<number>` maps the number people use to the ID and is the only
//! place that holds the number, so that a number given twice in two clones can be changed without rewriting versions.
//! The tree is private metadata: no `stw` command sends it anywhere.
use super::source::{self, Place};
use super::*;
use crate::work_item::domain::{self, Kind, Priority, State};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const NUMBERS: &str = "work-item-numbers";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Version {
    pub schema_version: u64,
    pub id: String,
    pub version: u64,
    pub title: String,
    pub kind: Kind,
    pub priority: Priority,
    pub state: State,
    pub actor: String,
    /// Unix seconds.
    pub at: i64,
    /// Fields of a later version of stw, kept by a change.
    #[serde(flatten)]
    pub other: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone)]
pub(crate) struct Item {
    pub number: u32,
    pub fields: Version,
    pub description: String,
}

pub(crate) struct New {
    pub number: Option<u32>,
    pub title: String,
    pub kind: Kind,
    pub priority: Priority,
    pub description: String,
}

/// Only the named fields change.
#[derive(Default)]
pub(crate) struct Change {
    pub title: Option<String>,
    pub kind: Option<Kind>,
    pub priority: Option<Priority>,
    pub state: Option<State>,
    pub description: Option<String>,
    /// Refuse unless this is still the current version.
    pub expect: Option<u64>,
}

fn number_path(number: u32) -> String {
    format!("{NUMBERS}/{number:04}")
}

/// The names in a folder; none where it does not exist.
fn names(tree: &gix::Tree<'_>, path: &str) -> StoreResult<Vec<String>> {
    let Some(entry) = tree.lookup_entry_by_path(path)? else {
        return Ok(vec![]);
    };
    let mut names = vec![];
    for entry in entry.object()?.try_into_tree()?.iter() {
        names.push(entry?.filename().to_string());
    }
    Ok(names)
}

/// Every taken number, ascending. A name that is no number stops the reading, so that no number is given twice.
pub(super) fn numbers(tree: &gix::Tree<'_>) -> Result<Vec<u32>> {
    let mut numbers = names(tree, NUMBERS)
        .map_err(refusal)?
        .iter()
        .map(|name| name.parse())
        .collect::<std::result::Result<Vec<u32>, _>>()
        .map_err(|_| Error::preflight("unreadable work item number in the metadata"))?;
    numbers.sort_unstable();
    Ok(numbers)
}

/// The number of the ID of an item: the one place that finds an item in a tree.
pub(super) fn id_of(tree: &gix::Tree<'_>, number: u32) -> Result<String> {
    let path = number_path(number);
    let reference = domain::reference(number);
    if tree.lookup_entry_by_path(&path).map_err(refusal)?.is_none() {
        return Err(Error::preflight(format!("no work item {reference}")));
    }
    let id = String::from_utf8(blob(tree, &path).map_err(refusal)?).map_err(refusal)?;
    if id.len() != 21 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Error::preflight(format!(
            "unreadable work item {reference}"
        )));
    }
    Ok(id)
}

fn read_version(tree: &gix::Tree<'_>, number: u32, id: &str, version: u64) -> StoreResult<Item> {
    let path = format!("work-items/{id}/{version}");
    let raw: serde_json::Value = serde_json::from_slice(&blob(tree, &format!("{path}.json"))?)?;
    // A later format may lack fields of this one: say so before reading them.
    if let Some(format) = raw["schema_version"].as_u64().filter(|format| *format > 1) {
        return Err(format!("newer format {format}; read it with a newer stw").into());
    }
    let fields: Version = serde_json::from_value(raw)?;
    if fields.schema_version != 1 || fields.id != id || fields.version != version {
        return Err("fields do not match their place".into());
    }
    let description = String::from_utf8(blob(tree, &format!("{path}.md"))?)?;
    Ok(Item {
        number,
        fields,
        description,
    })
}

fn version(tree: &gix::Tree<'_>, number: u32, id: &str, version: u64) -> Result<Item> {
    read_version(tree, number, id, version).map_err(|why| {
        Error::preflight(format!(
            "unreadable work item {} version {version}: {why}",
            domain::reference(number)
        ))
    })
}

fn current(tree: &gix::Tree<'_>, number: u32) -> Result<Item> {
    let id = id_of(tree, number)?;
    let last = names(tree, &format!("work-items/{id}"))
        .map_err(refusal)?
        .iter()
        // Either file of a version counts: one that lost a file is unreadable, not absent.
        .filter_map(|name| name.split_once('.')?.0.parse().ok())
        .max()
        .ok_or_else(|| {
            Error::preflight(format!(
                "unreadable work item {}: no version",
                domain::reference(number)
            ))
        })?;
    version(tree, number, &id, last)
}

/// The number of each ID. Each number file is read once, so that finding many items costs no more than finding one.
pub(super) fn index(tree: &gix::Tree<'_>) -> HashMap<String, u32> {
    let read = || -> StoreResult<HashMap<String, u32>> {
        let mut found = HashMap::new();
        let Some(folder) = tree.lookup_entry_by_path(NUMBERS)? else {
            return Ok(found);
        };
        for entry in folder.object()?.try_into_tree()?.iter() {
            let entry = entry?;
            let Ok(number) = entry.filename().to_string().parse() else {
                return Ok(HashMap::new());
            };
            let id = entry.object()?.data.clone();
            found.insert(String::from_utf8_lossy(&id).into_owned(), number);
        }
        Ok(found)
    };
    read().unwrap_or_default()
}

/// The current version of the item with this ID, where it can be read.
pub(super) fn by_id(tree: &gix::Tree<'_>, index: &HashMap<String, u32>, id: &str) -> Option<Item> {
    current(tree, *index.get(id)?).ok()
}

/// An earlier version of `item`, where it can be read.
pub(super) fn at(tree: &gix::Tree<'_>, item: &Item, wanted: u64) -> Option<Item> {
    version(tree, item.number, &item.fields.id, wanted).ok()
}

/// The ID that `key` writes.
pub(super) fn parse_id(text: &str) -> Option<Id> {
    let mut bits: u128 = 0;
    for c in text.bytes() {
        bits = bits << 5 | super::ALPHABET.iter().position(|a| *a == c)? as u128;
    }
    let mut bytes = [0; 13];
    bytes.copy_from_slice(&bits.to_be_bytes()[3..]);
    let id = Id(bytes);
    (key(id) == text).then_some(id)
}

fn writes(item: &Item) -> Result<[(String, Vec<u8>); 2]> {
    let path = format!("work-items/{}/{}", item.fields.id, item.fields.version);
    let fields = serde_json::to_vec(&item.fields).map_err(failure)?;
    Ok([
        (format!("{path}.json"), fields),
        (format!("{path}.md"), item.description.clone().into_bytes()),
    ])
}

pub(super) fn registered_tip(repo: &gix::Repository) -> Result<gix::ObjectId> {
    snapshot(repo)
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("repository is not registered; run stw init"))
}

pub(super) fn tree_at(repo: &gix::Repository, tip: gix::ObjectId) -> Result<gix::Tree<'_>> {
    let tree = repo
        .find_commit(tip)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    registered(&tree).map_err(refusal)?;
    Ok(tree)
}

pub(super) fn writer() -> Result<String> {
    let actor = crate::change::claim::claim_agent(None)?;
    if actor == "unknown" {
        return Err(Error::preflight("set STW_ACTOR to write a work item"));
    }
    Ok(actor)
}

fn now() -> i64 {
    gix::date::Time::now_local_or_utc().seconds
}

/// The number is the highest one plus one, chosen again when another writer was first.
pub(crate) fn create(new: &New) -> Result<Item> {
    let repo = changing()?;
    let actor = writer()?;
    let id = key(random_id().map_err(refusal)?);
    for attempt in 0..32 {
        let old = registered_tip(&repo)?;
        let tree = tree_at(&repo, old)?;
        let taken = numbers(&tree)?;
        let number = match new.number {
            Some(number) if taken.contains(&number) => {
                return Err(Error::preflight(format!(
                    "{} exists already",
                    domain::reference(number)
                )))
            }
            Some(number) => number,
            None => taken
                .last()
                .copied()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| Error::preflight("no work item number is left"))?,
        };
        let item = Item {
            number,
            fields: Version {
                schema_version: 1,
                id: id.clone(),
                version: 1,
                title: new.title.clone(),
                kind: new.kind,
                priority: new.priority,
                state: State::Open,
                actor: actor.clone(),
                at: now(),
                other: Default::default(),
            },
            description: new.description.clone(),
        };
        let [fields, description] = writes(&item)?;
        let mapping = (number_path(number), id.clone().into_bytes());
        if publish(
            &repo,
            Some(old),
            &tree,
            [mapping, fields, description],
            &format!("Create work item {}", domain::reference(number)),
        )? {
            return Ok(item);
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(&repo))
}

/// Add a version with the named fields changed. `false`: nothing differs and nothing is written.
pub(crate) fn change(number: u32, change: &Change) -> Result<(Item, bool)> {
    let repo = changing()?;
    let actor = writer()?;
    for attempt in 0..32 {
        let old = registered_tip(&repo)?;
        let tree = tree_at(&repo, old)?;
        let before = current(&tree, number)?;
        if let Some(expected) = change.expect {
            if expected != before.fields.version {
                return Err(Error::preflight(format!(
                    "{} is at version {}, not {expected}; read it again",
                    domain::reference(number),
                    before.fields.version
                )));
            }
        }
        let mut item = before.clone();
        if let Some(title) = &change.title {
            item.fields.title.clone_from(title);
        }
        item.fields.kind = change.kind.unwrap_or(item.fields.kind);
        item.fields.priority = change.priority.unwrap_or(item.fields.priority);
        item.fields.state = change.state.unwrap_or(item.fields.state);
        if let Some(description) = &change.description {
            item.description.clone_from(description);
        }
        if item.fields == before.fields && item.description == before.description {
            return Ok((before, false));
        }
        item.fields.version += 1;
        item.fields.actor.clone_from(&actor);
        item.fields.at = now();
        if publish(
            &repo,
            Some(old),
            &tree,
            writes(&item)?,
            &format!("Set work item {}", domain::reference(number)),
        )? {
            return Ok((item, true));
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(&repo))
}

/// The place of the items of `own`; an error says why it cannot be read now.
pub(super) fn kept(own: gix::Repository) -> Result<Place> {
    let tip = registered_tip(&own)?;
    source::place(&own, tip)?.map_err(Error::preflight)
}

/// The repository to write items into.
fn changing() -> Result<gix::Repository> {
    let own = open()?;
    let place = kept(own.clone())?;
    if place.repo.common_dir() == own.common_dir() {
        return Ok(own);
    }
    crate::repo::open_for_commit(place.repo.git_dir()).map_err(refusal)
}

pub(super) fn reading() -> Result<gix::Repository> {
    let cwd = std::env::current_dir()?;
    let repo = crate::repo::discover::discover(&cwd)
        .ok_or_else(|| Error::preflight("not a Git repository"))?;
    crate::repo::open_isolated(repo.git_dir()).map_err(refusal)
}

/// The current version of every item, by number. One that cannot be read keeps its number and says why.
pub(crate) fn list() -> Result<Vec<(u32, Result<Item>)>> {
    let place = kept(reading()?)?;
    let tree = tree_at(&place.repo, place.tip)?;
    Ok(numbers(&tree)?
        .into_iter()
        .map(|number| (number, current(&tree, number)))
        .collect())
}

/// One version, the current one without a number, and the number of the current one.
/// Also gives the ID of the place that keeps the item.
pub(crate) fn show(number: u32, wanted: Option<u64>) -> Result<(Item, u64, Id)> {
    let place = kept(reading()?)?;
    let tree = tree_at(&place.repo, place.tip)?;
    let item = current(&tree, number)?;
    let last = item.fields.version;
    match wanted {
        None => Ok((item, last, place.repository)),
        Some(wanted) if (1..=last).contains(&wanted) => Ok((
            version(&tree, number, &item.fields.id, wanted)?,
            last,
            place.repository,
        )),
        Some(wanted) => Err(Error::preflight(format!(
            "{} has no version {wanted}; the current one is {last}",
            domain::reference(number)
        ))),
    }
}

/// Every version, oldest first.
pub(crate) fn history(number: u32) -> Result<Vec<Item>> {
    let place = kept(reading()?)?;
    let tree = tree_at(&place.repo, place.tip)?;
    let last = current(&tree, number)?;
    (1..=last.fields.version)
        .map(|n| version(&tree, number, &last.fields.id, n))
        .collect()
}

/// One read-only snapshot of a repository's fixed place, without changing the process directory.
pub(crate) fn in_repository(
    dir: &std::path::Path,
) -> Result<(String, gix::ObjectId, Vec<(u32, Result<Item>)>)> {
    let repo = crate::repo::open_isolated(dir).map_err(refusal)?;
    let place = kept(repo)?;
    let tree = tree_at(&place.repo, place.tip)?;
    let items = numbers(&tree)?
        .into_iter()
        .map(|number| (number, current(&tree, number)))
        .collect();
    Ok((key(place.repository), place.tip, items))
}

/// A fixed place, with its clone-local directory kept inside the server.
pub(crate) struct Location {
    pub tip: gix::ObjectId,
    pub directory: std::path::PathBuf,
}

/// The identity and state of the fixed place, without reading its contents.
pub(crate) fn location(dir: &std::path::Path) -> Result<Location> {
    let repo = crate::repo::open_isolated(dir).map_err(refusal)?;
    let place = kept(repo)?;
    Ok(Location {
        tip: place.tip,
        directory: place.repo.common_dir().canonicalize()?,
    })
}

/// One current item of a fixed place. An absent number differs from an unreadable item.
pub(crate) fn one_in_repository(
    dir: &std::path::Path,
    number: u32,
) -> Result<Option<(String, Result<Item>)>> {
    let repo = crate::repo::open_isolated(dir).map_err(refusal)?;
    let place = kept(repo)?;
    let tree = tree_at(&place.repo, place.tip)?;
    if !numbers(&tree)?.contains(&number) {
        return Ok(None);
    }
    Ok(Some((key(place.repository), current(&tree, number))))
}
