//! Read-only inventory of local record references. Only generic diagnostic classes leave the scanner.
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use gix::{
    objs::{tree::EntryKind, Kind},
    ObjectId, Repository,
};
use serde::Serialize;
use serde_json::Value;

const MAX_BYTES: u64 = 128 << 20;
const MAX_OBJECTS: usize = 100_000;
const RECORD_LIMIT: u64 = 1 << 20;
const REF_PREFIX: &str = "refs/stw/";

#[derive(Subcommand)]
pub(crate) enum DoctorCommand {
    /// Check local record refs and their required objects (read-only)
    Records(RecordsArgs),
}

#[derive(Args)]
pub(crate) struct RecordsArgs {
    /// Run as if started in PATH
    #[arg(short = 'C', value_name = "PATH")]
    path: Option<PathBuf>,
    /// Print one JSON object instead of text
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Problem {
    Unreadable,
    Truncated,
    RecordTooLarge,
    UnknownPartner,
    Dangling,
    Invalid,
    Unsupported,
    Budget,
}
impl Problem {
    fn code(self) -> &'static str {
        match self {
            Self::Unreadable => "unreadable",
            Self::Truncated => "truncated",
            Self::RecordTooLarge => "record-too-large",
            Self::UnknownPartner => "inventory-incomplete",
            Self::Dangling => "dangling",
            Self::Invalid => "schema-invalid",
            Self::Unsupported => "unsupported",
            Self::Budget => "budget",
        }
    }
}

type Check<T = ()> = Result<T, Problem>;

#[derive(Serialize)]
struct Diagnostic {
    #[serde(rename = "ref")]
    reference: Option<String>,
    code: &'static str,
    lost_kind: &'static str,
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    complete: bool,
    ownership_checked: bool,
    refs_seen: usize,
    refs_checked: usize,
    unchecked_count: usize,
    incomplete_reason: Option<&'static str>,
    diagnostics: Vec<Diagnostic>,
}
impl Report {
    fn new() -> Self {
        Self {
            schema_version: 1,
            complete: true,
            ownership_checked: false,
            refs_seen: 0,
            refs_checked: 0,
            unchecked_count: 0,
            incomplete_reason: None,
            diagnostics: Vec::new(),
        }
    }
    fn note_incomplete(&mut self, reason: &'static str) {
        self.complete = false;
        if reason == "budget"
            || (reason == "inventory" && self.incomplete_reason != Some("budget"))
            || self.incomplete_reason.is_none()
        {
            self.incomplete_reason = Some(reason);
        }
    }
    fn diagnostic(&mut self, name: Option<&str>, problem: Problem, kind: &'static str) {
        self.diagnostics.push(Diagnostic {
            reference: name.map(|n| crate::github::reads::escape_untrusted(n, n.chars().count()).0),
            code: problem.code(),
            lost_kind: kind,
        });
    }
}

struct Budget {
    deadline: Instant,
    reads: usize,
    bytes: u64,
    exhausted: bool,
}
impl Budget {
    fn new(deadline: Instant) -> Self {
        Self {
            deadline,
            reads: 0,
            bytes: 0,
            exhausted: false,
        }
    }
    fn time(&mut self) -> Check {
        if self.exhausted || Instant::now() >= self.deadline {
            self.exhausted = true;
            return Err(Problem::Budget);
        }
        Ok(())
    }
    fn charge(&mut self, bytes: u64) -> Check {
        self.time()?;
        if self.reads >= MAX_OBJECTS || bytes > MAX_BYTES.saturating_sub(self.bytes) {
            self.exhausted = true;
            return Err(Problem::Budget);
        }
        self.reads += 1;
        self.bytes += bytes;
        Ok(())
    }
}

struct Scanner<'a> {
    repo: &'a Repository,
    budget: Budget,
    refs: BTreeMap<String, Option<ObjectId>>,
    /// Raw names that the enumeration reported as unsupported.
    unsupported: BTreeSet<Vec<u8>>,
    headers: BTreeMap<ObjectId, (Kind, u64)>,
    retained: BTreeSet<ObjectId>,
    inventory_complete: bool,
}

impl<'a> Scanner<'a> {
    fn header(&mut self, oid: ObjectId) -> Check<(Kind, u64)> {
        self.budget.time()?;
        if let Some(header) = self.headers.get(&oid) {
            return Ok(*header);
        }
        self.budget.charge(0)?;
        let header = self
            .repo
            .try_find_header(oid)
            .map_err(|_| Problem::Unreadable)?
            .ok_or(Problem::Dangling)?;
        let result = (header.kind(), header.size());
        self.headers.insert(oid, result);
        Ok(result)
    }
    fn expect(&mut self, oid: ObjectId, kind: Kind) -> Check<u64> {
        let (actual, size) = self.header(oid)?;
        if actual != kind {
            return Err(Problem::Invalid);
        }
        Ok(size)
    }
    fn materialize(&mut self, oid: ObjectId, kind: Kind, maximum: u64) -> Check {
        let size = self.expect(oid, kind)?;
        // The global read budget is an incompleteness condition, not a damaged object.
        if maximum < MAX_BYTES && size > maximum {
            return Err(Problem::RecordTooLarge);
        }
        self.budget.charge(size)
    }
    fn commit(&mut self, oid: ObjectId) -> Check<gix::Commit<'a>> {
        self.materialize(oid, Kind::Commit, MAX_BYTES)?;
        self.repo.find_commit(oid).map_err(|_| Problem::Unreadable)
    }
    fn tree(&mut self, oid: ObjectId) -> Check<gix::Tree<'a>> {
        self.materialize(oid, Kind::Tree, MAX_BYTES)?;
        self.repo.find_tree(oid).map_err(|_| Problem::Unreadable)
    }
    fn blob(&mut self, oid: ObjectId, maximum: u64) -> Check<gix::Blob<'a>> {
        self.materialize(oid, Kind::Blob, maximum)?;
        self.repo.find_blob(oid).map_err(|_| Problem::Unreadable)
    }
    fn json(&mut self, oid: ObjectId, maximum: u64) -> Check<Value> {
        let blob = self.blob(oid, maximum)?;
        parse_json(&blob.data)
    }
    fn partner(&self, name: &str) -> Check {
        match self.refs.get(name) {
            Some(Some(_)) => Ok(()),
            Some(None) => Err(Problem::Unreadable),
            None if self.inventory_complete => Err(Problem::Dangling),
            None => match self.repo.common_dir().join(name).symlink_metadata() {
                Ok(metadata) if !metadata.is_dir() => Err(Problem::Unreadable),
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(Problem::Unreadable),
                _ => Err(Problem::UnknownPartner),
            },
        }
    }
    fn retained(&mut self, oid: ObjectId, expected: Option<Kind>) -> Check {
        let (kind, size) = self.header(oid)?;
        if expected.is_some_and(|expected| kind != expected) {
            return Err(Problem::Invalid);
        }
        if !self.retained.contains(&oid) {
            // Commit holders have no arbitrary history walk, but the object itself must be readable.
            self.budget.charge(size)?;
            let object = self
                .repo
                .find_object(oid)
                .map_err(|_| Problem::Unreadable)?;
            if object.data.len() as u64 != size {
                return Err(Problem::Unreadable);
            }
            if kind == Kind::Commit
                && object
                    .try_into_commit()
                    .map_err(|_| Problem::Invalid)?
                    .decode()
                    .is_err()
            {
                return Err(Problem::Invalid);
            }
            self.retained.insert(oid);
        }
        Ok(())
    }
    fn change(&mut self, namespace: &str, rest: &str, oid: ObjectId) -> Check {
        let (id, part) = rest.split_once('/').ok_or(Problem::Invalid)?;
        if !super::id::is_canonical(id) {
            return Err(Problem::Invalid);
        }
        match part {
            "meta" => {
                let meta = self.json(oid, RECORD_LIMIT)?;
                if meta["schema"].as_u64().is_some_and(|v| v != 1) {
                    return Err(Problem::Unsupported);
                }
                if meta["schema"] != 1 || meta["id"] != id || !meta["facts"].is_array() {
                    return Err(Problem::Invalid);
                }
                let head_name = format!("{namespace}{id}/head");
                self.partner(&head_name)?;
                let head = self.refs[&head_name].ok_or(Problem::Unreadable)?;
                let change = super::store::Change {
                    id: id.into(),
                    meta,
                    meta_oid: Some(oid),
                    head,
                    closed: namespace == super::store::CLOSED,
                    local: Default::default(),
                };
                let base = change.base().map_err(|_| Problem::Invalid)?;
                self.retained(base, Some(Kind::Commit))?;
                let prefix = format!("{namespace}{id}/pred/");
                let mut predecessors = Vec::new();
                for (name, oid) in self
                    .refs
                    .range(prefix.clone()..)
                    .take_while(|(name, _)| name.starts_with(&prefix))
                {
                    self.budget.time()?;
                    let ordinal = name[prefix.len()..]
                        .parse::<usize>()
                        .map_err(|_| Problem::Invalid)?;
                    predecessors.push((ordinal, oid.ok_or(Problem::Unreadable)?));
                }
                if !super::local_review::check_change_record(change, predecessors) {
                    return Err(Problem::Invalid);
                }
                Ok(())
            }
            "head" => {
                self.retained(oid, Some(Kind::Commit))?;
                self.partner(&format!("{namespace}{id}/meta"))
            }
            pred if pred.strip_prefix("pred/").is_some_and(number) => {
                self.retained(oid, Some(Kind::Commit))?;
                self.partner(&format!("{namespace}{id}/meta"))
            }
            _ => Err(Problem::Unsupported),
        }
    }
    fn review(&mut self, id: &str, oid: ObjectId) -> Check {
        let id = id
            .strip_suffix("/meta")
            .filter(|id| super::id::is_canonical(id))
            .ok_or(Problem::Invalid)?;
        self.expect(oid, Kind::Commit)?;
        let repo = self.repo;
        let mut failure = None;
        let ok = super::local_review::check_record(repo, id, oid, |object, maximum| {
            let result = self
                .header(object)
                .and_then(|(_, size)| self.budget.charge(size.min(maximum)));
            if let Err(problem) = result {
                failure = Some(problem);
            }
            result.is_ok()
        });
        if let Some(problem) = failure {
            Err(problem)
        } else if self.budget.exhausted {
            Err(Problem::Budget)
        } else {
            match ok {
                super::local_review::RecordCheck::Valid => Ok(()),
                super::local_review::RecordCheck::Invalid => Err(Problem::Invalid),
                super::local_review::RecordCheck::Unsupported => Err(Problem::Unsupported),
            }
        }
    }
    fn data(&mut self, rest: &str, oid: ObjectId, incoming: bool) -> Check {
        let (category, id) = rest.split_once('/').ok_or(Problem::Invalid)?;
        if !super::data::PUBLIC.contains(&category) && !super::data::LOCAL.contains(&category) {
            return Err(Problem::Unsupported);
        }
        if incoming && !super::data::is_public(category) {
            return Err(Problem::Unsupported);
        }
        super::data::record_ref(category, id).map_err(|_| Problem::Invalid)?;
        if category == "conflict-pins" {
            self.partner(&format!("refs/stw/data/conflicts/{id}"))?;
            return self.pins(oid);
        }
        let tree_id = self
            .commit(oid)?
            .tree_id()
            .map_err(|_| Problem::Invalid)?
            .detach();
        let entries =
            super::data::tree_entries(&self.tree(tree_id)?).map_err(|_| Problem::Invalid)?;
        if entries.is_empty() {
            return Err(Problem::Invalid);
        }
        let mut size = 0u64;
        let mut messages = Vec::new();
        for entry in entries {
            self.budget.time()?;
            let event = entry.oid;
            size = size
                .checked_add(self.expect(event, Kind::Blob)?)
                .ok_or(Problem::RecordTooLarge)?;
            if size > RECORD_LIMIT {
                return Err(Problem::RecordTooLarge);
            }
            let blob = self.blob(event, RECORD_LIMIT)?;
            let value = parse_json(&blob.data)?;
            if !value.is_object() {
                return Err(Problem::Invalid);
            }
            if category == "conflicts" {
                if value["schema"].as_u64().is_some_and(|v| v != 1) {
                    return Err(Problem::Unsupported);
                }
                let record: crate::conflicts::record::Record =
                    serde_json::from_slice(&blob.data).map_err(|_| Problem::Invalid)?;
                let canonical = super::data::canonical(
                    &serde_json::to_value(&record).map_err(|_| Problem::Invalid)?,
                )
                .map_err(|_| Problem::Invalid)?;
                if canonical != blob.data {
                    return Err(Problem::Invalid);
                }
                if record.change != id {
                    return Err(Problem::Invalid);
                }
                super::conflict_records::validate(&record).map_err(|_| Problem::Invalid)?;
                self.partner(&format!("refs/stw/data/conflict-pins/{id}"))?;
                self.conflict_objects(&record)?;
            } else if category == "messages" {
                messages.push(value);
            }
        }
        if category == "messages" && !super::message::check_events(id, &messages) {
            return Err(Problem::Invalid);
        }
        Ok(())
    }
    fn conflict_objects(&mut self, record: &crate::conflicts::record::Record) -> Check {
        for id in [
            Some(record.commit),
            Some(record.source),
            Some(record.parent),
            Some(record.origin.onto),
            Some(record.origin.old_head),
            record.resolved_by,
        ]
        .into_iter()
        .flatten()
        {
            self.retained(id, Some(Kind::Commit))?;
        }
        for path in &record.paths {
            let terms = path.terms.terms().iter().chain(
                path.blocks
                    .iter()
                    .flat_map(|blocks| &blocks.terms)
                    .flat_map(|block| block.terms.terms()),
            );
            for side in terms.filter_map(|term| term.side) {
                let expected = match side.mode {
                    0o100644 | 0o100755 | 0o120000 => Kind::Blob,
                    0o040000 => Kind::Tree,
                    0o160000 => {
                        // A gitlink target can live solely in its submodule.
                        match self.retained(side.oid, Some(Kind::Commit)) {
                            Ok(()) | Err(Problem::Dangling) => continue,
                            Err(problem) => return Err(problem),
                        }
                    }
                    _ => return Err(Problem::Invalid),
                };
                self.retained(side.oid, Some(expected))?;
            }
        }
        Ok(())
    }
    fn pins(&mut self, oid: ObjectId) -> Check {
        let commit = self.commit(oid)?;
        let tree_id = commit.tree_id().map_err(|_| Problem::Invalid)?.detach();
        let parents = commit
            .parent_ids()
            .map(|id| id.detach())
            .collect::<Vec<_>>();
        for parent in parents {
            self.retained(parent, Some(Kind::Commit))?;
        }
        let entries = self
            .tree(tree_id)?
            .decode()
            .map_err(|_| Problem::Invalid)?
            .entries
            .into_iter()
            .map(|entry| {
                (
                    entry.filename.to_owned(),
                    entry.mode.kind(),
                    entry.oid.to_owned(),
                )
            })
            .collect::<Vec<_>>();
        for (name, kind, id) in entries {
            if name != format!("pin-{id}").as_bytes() {
                return Err(Problem::Invalid);
            }
            let expected = match kind {
                EntryKind::Blob => Kind::Blob,
                EntryKind::Tree => Kind::Tree,
                _ => return Err(Problem::Invalid),
            };
            self.retained(id, Some(expected))?;
        }
        Ok(())
    }
    fn task(&mut self, key: &str, oid: ObjectId) -> Check {
        if !crate::git_runner::valid_task_name(key) {
            return Err(Problem::Invalid);
        }
        let commit = self.commit(oid)?;
        let info = commit.decode().map_err(|_| Problem::Invalid)?;
        let value: Value =
            serde_json::from_slice(info.message.as_ref()).map_err(|_| Problem::Invalid)?;
        if !value["format"].is_string() {
            return Err(Problem::Invalid);
        }
        if value["format"] != "stw-workspace-v1" {
            return Err(Problem::Unsupported);
        }
        let index = object_field(&value, "index")?;
        let base = object_field(&value, "base")?;
        if !value["included"].is_array()
            || !value["omitted"].is_array()
            || commit.parent_ids().next().map(|id| id.detach()) != Some(index)
        {
            return Err(Problem::Invalid);
        }
        let index_commit = self.commit(index)?;
        if index_commit.parent_ids().next().map(|id| id.detach()) != Some(base) {
            return Err(Problem::Invalid);
        }
        self.retained(base, Some(Kind::Commit))?;
        Ok(())
    }
    fn restack(&mut self, oid: ObjectId) -> Check {
        let tree_id = self
            .commit(oid)?
            .tree_id()
            .map_err(|_| Problem::Invalid)?
            .detach();
        let tree = self.tree(tree_id)?;
        let entry = tree
            .lookup_entry_by_path("plan.json")
            .map_err(|_| Problem::Invalid)?
            .ok_or(Problem::Invalid)?;
        let blob_id = entry.object_id();
        let value = self.json(blob_id, MAX_BYTES)?;
        if !value["branch"].is_string()
            || !value["onto"].is_string()
            || !value["pairs"]
                .as_array()
                .is_some_and(|p| p.iter().all(Value::is_string))
        {
            return Err(Problem::Invalid);
        }
        for field in ["old", "onto_oid", "new", "oldbase"] {
            self.retained(object_field(&value, field)?, Some(Kind::Commit))?;
        }
        Ok(())
    }
    fn check(&mut self, name: &str, oid: ObjectId) -> Check {
        let rest = name.strip_prefix(REF_PREFIX).ok_or(Problem::Unsupported)?;
        if name == crate::task_storage::store::STATE {
            return self.commit(oid).map(|_| ());
        }
        if rest == "backup-counter" {
            let blob = self.blob(oid, 4096)?;
            let text = std::str::from_utf8(&blob.data).map_err(|_| Problem::Invalid)?;
            return if text.split(' ').next().is_some_and(number) {
                Ok(())
            } else {
                Err(Problem::Invalid)
            };
        }
        let (family, key) = rest.split_once('/').ok_or(Problem::Unsupported)?;
        match family {
            "recovery" if key.starts_with("sync/") => {
                let (run, n) = key[5..].split_once('/').ok_or(Problem::Invalid)?;
                if crate::git_runner::RunId::parse(run).is_none() || !number(n) {
                    return Err(Problem::Invalid);
                }
                self.retained(oid, Some(Kind::Commit))
            }
            "changes" | "recovery" => self.change(&format!("{REF_PREFIX}{family}/"), key, oid),
            "review" => self.review(key, oid),
            "data" | "data-incoming" => self.data(key, oid, family == "data-incoming"),
            "claim" => {
                let blob = self.blob(oid, 16 * 1024)?;
                let value = parse_json(&blob.data)?;
                if value["v"].as_u64().is_some_and(|v| v != 1) {
                    return Err(Problem::Unsupported);
                }
                let claim = serde_json::from_slice(&blob.data).map_err(|_| Problem::Invalid)?;
                super::claim::validate_claim(name, claim).map_err(|_| Problem::Invalid)?;
                Ok(())
            }
            "tasks" => self.task(key, oid),
            "op" => self.hold(key, true, false, oid),
            "op-head" => self.hold(key, true, true, oid),
            "backup" => self.hold(key, false, false, oid),
            "resolve-backup" => {
                let (id, number) = key.split_once('/').ok_or(Problem::Invalid)?;
                if !super::id::is_canonical(id) || !positive_number(number) {
                    return Err(Problem::Invalid);
                }
                self.retained(oid, Some(Kind::Commit))
            }
            "carry-over" if key.strip_prefix("pr-").is_some_and(number) => {
                self.retained(oid, Some(Kind::Commit))
            }
            "restack-prepared" | "restack-applied"
                if key.len() == 32
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) =>
            {
                self.restack(oid)
            }
            _ => Err(Problem::Unsupported),
        }
    }
    fn hold(&mut self, key: &str, operation: bool, commit: bool, oid: ObjectId) -> Check {
        let (id, n) = key.split_once('/').ok_or(Problem::Invalid)?;
        let valid = if operation {
            crate::journal::valid_id(id)
        } else {
            number(id)
        };
        let n = if operation {
            n.strip_suffix("-after").unwrap_or(n)
        } else {
            n
        };
        if !valid || !number(n) || (!operation && (id == "0" || n == "0")) {
            return Err(Problem::Invalid);
        }
        if commit {
            self.retained(oid, Some(Kind::Commit))
        } else {
            self.retained(oid, None)
        }
    }
}

fn parse_json(bytes: &[u8]) -> Check<Value> {
    serde_json::from_slice(bytes).map_err(|error| {
        if error.is_eof() {
            Problem::Truncated
        } else {
            Problem::Invalid
        }
    })
}

fn number(text: &str) -> bool {
    text.parse::<u64>().is_ok_and(|n| n.to_string() == text)
}
fn positive_number(text: &str) -> bool {
    text != "0" && number(text)
}
fn object_field(value: &Value, key: &str) -> Check<ObjectId> {
    value[key]
        .as_str()
        .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok())
        .ok_or(Problem::Invalid)
}
fn category(name: &str) -> &'static str {
    let rest = name.strip_prefix(REF_PREFIX).unwrap_or_default();
    match rest.split('/').next().unwrap_or_default() {
        "changes" | "recovery" if !rest.starts_with("recovery/sync/") => "change record",
        "review" => "review history",
        "data" | "data-incoming" => "data events or pins",
        "claim" => "claim",
        "tasks" => "checkpoint",
        "restack-prepared" | "restack-applied" => "restack record",
        "op" | "op-head" | "backup" | "resolve-backup" | "backup-counter" | "carry-over"
        | "recovery" => "retained object",
        _ => "record",
    }
}

/// The prefixed gix inventory can skip a corrupt row elsewhere in packed-refs.
fn check_packed_inventory(scanner: &mut Scanner<'_>) -> Check {
    let common = scanner.repo.common_dir();
    let path = common.join("packed-refs");
    let file = match crate::review_body::open_review_body_file(&path) {
        Ok(file) => file,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && path
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(());
        }
        Err(_) => return Err(Problem::Unreadable),
    };
    let metadata = file.metadata().map_err(|_| Problem::Unreadable)?;
    if !metadata.is_file() {
        return Err(Problem::Unreadable);
    }
    scanner.budget.charge(metadata.len())?;
    let mut bytes = Vec::new();
    file.take(metadata.len().saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|_| Problem::Unreadable)?;
    if bytes.len() as u64 != metadata.len() {
        return Err(Problem::Unreadable);
    }
    let sorted = packed_sorted(&bytes)?;
    let entries = gix::refs::packed::Iter::new(&bytes, scanner.repo.object_hash())
        .map_err(|_| Problem::Unreadable)?;
    let mut seen = BTreeSet::new();
    let mut previous = None;
    for entry in entries {
        scanner.budget.time()?;
        let entry = entry.map_err(|_| Problem::Unreadable)?;
        let name: &[u8] = entry.name.as_bstr().as_ref();
        if entry.target().is_null()
            || !seen.insert(name)
            || (sorted && previous.is_some_and(|p| p >= name))
        {
            return Err(Problem::Unreadable);
        }
        previous = Some(name);
        if name.starts_with(REF_PREFIX.as_bytes()) {
            let Ok(name) = std::str::from_utf8(name) else {
                // Accept it only if the enumeration has already reported it.
                if scanner.unsupported.contains(name) {
                    continue;
                }
                return Err(Problem::Unreadable);
            };
            match scanner.refs.get(name) {
                Some(Some(oid)) if *oid == entry.target() => {}
                // A loose ref may legitimately override a packed value.
                Some(_) if common.join(name).symlink_metadata().is_ok() => {}
                _ => return Err(Problem::Unreadable),
            }
        }
    }
    Ok(())
}

fn packed_sorted(bytes: &[u8]) -> Check<bool> {
    if bytes.windows(2).any(|line_end| line_end == b"\r\n") {
        return Err(Problem::Unreadable);
    }
    let header = bytes
        .split(|&byte| byte == b'\n')
        .next()
        .unwrap_or_default();
    Ok(header
        .strip_prefix(b"# pack-refs with:")
        .is_some_and(|traits| {
            traits
                .split(|byte| byte.is_ascii_whitespace())
                .any(|name| name == b"sorted")
        }))
}

fn scan(repo: &Repository, deadline: Instant) -> Report {
    scan_with_budget(repo, Budget::new(deadline))
}

fn scan_with_budget(repo: &Repository, budget: Budget) -> Report {
    let mut report = Report::new();
    let mut scanner = Scanner {
        repo,
        budget,
        refs: BTreeMap::new(),
        unsupported: BTreeSet::new(),
        headers: BTreeMap::new(),
        retained: BTreeSet::new(),
        inventory_complete: true,
    };
    let mut inventory_error = false;
    // Recheck the packed file before enumeration. Repository discovery runs earlier.
    let packed = repo.common_dir().join("packed-refs");
    let packed_regular = match packed.metadata() {
        Ok(metadata) => metadata.is_file() && metadata.len() <= MAX_BYTES,
        Err(error) => {
            error.kind() == io::ErrorKind::NotFound
                && packed
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        }
    };
    let references = packed_regular.then(|| repo.references());

    let refs = references
        .as_ref()
        .and_then(|result| result.as_ref().ok())
        .and_then(|r| r.prefixed(REF_PREFIX).ok());
    if let Some(refs) = refs {
        for result in refs {
            if scanner.budget.time().is_err() {
                report.note_incomplete("budget");
                scanner.inventory_complete = false;
                break;
            }
            match result {
                Ok(reference) => {
                    let raw = reference.name().as_bstr();
                    let Ok(name) = std::str::from_utf8(raw.as_ref()) else {
                        // Invalid UTF-8 is outside the record-name formats. Count each raw name
                        // once and report it separately; lossy display must never merge two refs.
                        scanner.unsupported.insert(raw.to_vec());
                        report.note_incomplete("unsupported");
                        let escaped = crate::tidy_similarity::mask_bytes(raw.as_ref(), usize::MAX);
                        report.diagnostic(Some(&escaped), Problem::Unsupported, "record");
                        if scanner.budget.charge(raw.len() as u64).is_err() {
                            report.note_incomplete("budget");
                            scanner.inventory_complete = false;
                            break;
                        }
                        continue;
                    };
                    scanner
                        .refs
                        .insert(name.to_owned(), reference.try_id().map(|id| id.detach()));
                }
                Err(_) => {
                    scanner.inventory_complete = false;
                    report.note_incomplete("inventory");
                    inventory_error = true;
                }
            }
        }
    } else {
        scanner.inventory_complete = false;
        report.note_incomplete("inventory");
        inventory_error = true;
    }
    if packed_regular {
        match check_packed_inventory(&mut scanner) {
            Ok(()) => {}
            Err(Problem::Budget) => {
                scanner.inventory_complete = false;
                report.note_incomplete("budget");
            }
            Err(_) => {
                scanner.inventory_complete = false;
                report.note_incomplete("inventory");
                inventory_error = true;
            }
        }
    }
    if inventory_error {
        report.diagnostic(None, Problem::Unreadable, "record inventory");
    }
    report.refs_seen = scanner.refs.len() + scanner.unsupported.len();
    // Known refs can still be checked after an inventory error, but an absent partner is then unknown.
    let entries = scanner
        .refs
        .iter()
        .map(|(name, oid)| (name.clone(), *oid))
        .collect::<Vec<_>>();
    for (name, oid) in entries {
        if scanner.budget.time().is_err() {
            report.note_incomplete("budget");
            break;
        }
        let result = oid
            .ok_or(Problem::Unreadable)
            .and_then(|oid| scanner.check(&name, oid));
        match result {
            Ok(()) => report.refs_checked += 1,
            Err(Problem::Budget) => {
                report.note_incomplete("budget");
                break;
            }
            Err(
                problem
                @ (Problem::Unsupported | Problem::RecordTooLarge | Problem::UnknownPartner),
            ) => {
                let reason = match problem {
                    Problem::Unsupported => "unsupported",
                    Problem::RecordTooLarge => "record-size",
                    _ => "inventory",
                };
                report.note_incomplete(reason);
                report.diagnostic(Some(&name), problem, category(&name));
            }
            Err(problem) => {
                report.refs_checked += 1;
                report.diagnostic(Some(&name), problem, category(&name));
            }
        }
    }
    if scanner.budget.time().is_err() {
        report.note_incomplete("budget");
    }
    report.unchecked_count = report.refs_seen - report.refs_checked;
    report.diagnostics.sort_by(|a, b| {
        (&a.reference, a.code, a.lost_kind).cmp(&(&b.reference, b.code, b.lost_kind))
    });
    report
}

pub(crate) fn run(command: DoctorCommand) -> u8 {
    let DoctorCommand::Records(args) = command;
    let deadline = Instant::now() + Duration::from_secs(10);
    let path = args.path.or_else(|| std::env::current_dir().ok());
    let report = path
        .as_deref()
        .and_then(crate::repo::discover::discover)
        .map_or_else(
            || {
                let mut report = Report::new();
                report.note_incomplete("repository");
                report.diagnostic(None, Problem::Unreadable, "record inventory");
                report
            },
            |repo| scan(&repo, deadline),
        );
    if args.json {
        crate::output::print_json(&serde_json::to_value(&report).expect("fixed report schema"));
    } else {
        for row in &report.diagnostics {
            println!(
                "{} | {} | {}",
                row.reference.as_deref().unwrap_or("(inventory)"),
                row.code,
                row.lost_kind
            );
        }
        println!(
            "{} seen, {} checked, {} unchecked; complete={}",
            report.refs_seen, report.refs_checked, report.unchecked_count, report.complete
        );
        if let Some(reason) = report.incomplete_reason {
            println!("Incomplete: {reason}");
        }
        println!("Ownership consistency: not checked");
    }
    u8::from(!report.complete || !report.diagnostics.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_records_checks_packed_order_and_line_endings() {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let oid = repo.write_blob(b"fixture").unwrap();
        let path = repo.common_dir().join("packed-refs");
        let a = format!("{oid} refs/heads/a");
        let b = format!("{oid} refs/heads/b");
        let zero = "0".repeat(oid.to_string().len());
        for rows in [
            format!("{b}\n{a}\n"),
            format!("{a}\r\n"),
            format!("{a}\n{a}\n"),
            format!("{zero} refs/heads/a\n"),
        ] {
            std::fs::write(&path, format!("# pack-refs with: sorted\n{rows}")).unwrap();
            let report = scan(&repo, Instant::now() + Duration::from_secs(10));
            assert!(!report.complete, "{rows:?}");
            assert_eq!(report.incomplete_reason, Some("inventory"));
            assert_eq!(report.diagnostics.len(), 1);
        }
        // An older packed file without a sorted declaration may be unordered.
        std::fs::write(path, format!("{b}\n{a}\n")).unwrap();
        assert!(scan(&repo, Instant::now() + Duration::from_secs(10)).complete);
    }

    #[test]
    fn doctor_records_accepts_only_listed_non_utf8_packed_names() {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let oid = repo.write_blob(b"fixture").unwrap();
        let mut packed = format!("# pack-refs with: sorted\n{oid} refs/stw/r").into_bytes();
        packed.extend_from_slice(b"\x80\n");
        std::fs::write(repo.common_dir().join("packed-refs"), packed).unwrap();
        let mut scanner = Scanner {
            repo: &repo,
            budget: Budget::new(Instant::now() + Duration::from_secs(10)),
            refs: BTreeMap::new(),
            unsupported: BTreeSet::new(),
            headers: BTreeMap::new(),
            retained: BTreeSet::new(),
            inventory_complete: true,
        };
        assert_eq!(
            check_packed_inventory(&mut scanner),
            Err(Problem::Unreadable)
        );
        scanner.unsupported.insert(b"refs/stw/r\x80".to_vec());
        assert_eq!(check_packed_inventory(&mut scanner), Ok(()));
    }

    #[test]
    fn doctor_records_charges_the_raw_name_of_an_unsupported_ref() {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let oid = repo.write_blob(b"fixture").unwrap();
        let raw = b"refs/stw/r\x80";
        let mut packed = format!("# pack-refs with: sorted\n{oid} ").into_bytes();
        packed.extend_from_slice(raw);
        packed.push(b'\n');
        std::fs::write(repo.common_dir().join("packed-refs"), &packed).unwrap();
        // One charge for the packed file and one for the unsupported raw name.
        for (remaining, reason) in [(raw.len() - 1, "budget"), (raw.len(), "unsupported")] {
            let mut budget = Budget::new(Instant::now() + Duration::from_secs(10));
            budget.bytes = MAX_BYTES - (packed.len() + remaining) as u64;
            let report = scan_with_budget(&repo, budget);
            assert_eq!(report.refs_seen, 1);
            assert_eq!(
                report.incomplete_reason,
                Some(reason),
                "remaining: {remaining}"
            );
        }
    }

    #[test]
    fn doctor_records_budget_is_explicit() {
        let mut budget = Budget::new(Instant::now());
        assert_eq!(budget.charge(0), Err(Problem::Budget));
        let mut budget = Budget::new(Instant::now() + Duration::from_secs(10));
        assert_eq!(budget.charge(MAX_BYTES + 1), Err(Problem::Budget));
    }

    #[test]
    fn doctor_records_reports_unchecked_refs_after_budget() {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let refs = dir.path().join(".git/refs/stw/backup/1");
        std::fs::create_dir_all(&refs).unwrap();
        // A synthetically retained object; the exhausted budget is detected before its read.
        let object = repo.write_blob(b"fixture").unwrap();
        std::fs::write(refs.join("1"), format!("{object}\n")).unwrap();
        let mut budget = Budget::new(Instant::now() + Duration::from_secs(10));
        budget.reads = MAX_OBJECTS;
        let report = scan_with_budget(&repo, budget);
        assert!(!report.complete);
        assert_eq!(report.refs_seen, 1);
        assert_eq!(report.refs_checked, 0);
        assert_eq!(report.unchecked_count, 1);
        assert_eq!(report.incomplete_reason, Some("budget"));
        assert!(report.diagnostics.is_empty());
    }

    #[test]
    fn doctor_records_distinguishes_global_budget_from_record_cap() {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let bytes = vec![b'x'; (RECORD_LIMIT + 1) as usize];
        let oid = repo.write_blob(&bytes).unwrap().detach();
        let mut scanner = Scanner {
            repo: &repo,
            budget: Budget::new(Instant::now() + Duration::from_secs(10)),
            refs: BTreeMap::new(),
            unsupported: BTreeSet::new(),
            headers: BTreeMap::new(),
            retained: BTreeSet::new(),
            inventory_complete: true,
        };
        assert_eq!(
            scanner.materialize(oid, Kind::Blob, RECORD_LIMIT),
            Err(Problem::RecordTooLarge)
        );
        assert_eq!(scanner.materialize(oid, Kind::Blob, MAX_BYTES), Ok(()));
        scanner.budget.bytes = MAX_BYTES;
        assert_eq!(
            scanner.materialize(oid, Kind::Blob, MAX_BYTES),
            Err(Problem::Budget)
        );
    }
}
