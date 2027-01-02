//! Reconstruct running Task work from the detached checkout under its owner's lock.
use super::*;
use crate::task_storage::{Lifecycle, Oid, Task};
use gix::ObjectId;
use std::path::Path;

pub(crate) struct Active {
    id: String,
    generation: String,
    old: ObjectId,
    task: Task,
    claim: serde_json::Value,
    path: String,
    unfinished: Option<Unfinished>,
}

fn oid(id: ObjectId) -> Result<Oid> {
    Ok(Oid::Sha1(id.as_slice().try_into().map_err(refusal)?))
}

const TASK_BINDING: &str = "stw-task-binding";

pub(crate) fn binding(repo: &gix::Repository) -> Result<String> {
    let marker = std::fs::read_to_string(repo.git_dir().join(TASK_BINDING))
        .map_err(|_| Error::preflight("commit in the active Task worktree"))?;
    let (id, _) = marker
        .split_once(' ')
        .ok_or_else(|| Error::preflight("invalid Task binding"))?;
    if id.len() != 21
        || !id
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("invalid Task binding"));
    }
    Ok(id.into())
}

/// Remove only the local binding whose generation was just finished.
pub(crate) fn clear_binding(repo: &gix::Repository, id: &str, generation: &str) -> Result<()> {
    let path = repo.git_dir().join(TASK_BINDING);
    let value = match std::fs::read_to_string(&path) {
        Ok(value) => value,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(refusal(error)),
    };
    if value != format!("{id} {generation}") {
        return Err(Error::preflight("local Task binding changed after finish"));
    }
    std::fs::remove_file(path).map_err(refusal)
}

/// Check the claim without interpreting Git history. An interrupted operation
/// can be closed even when a later reset requires a separate ownership check.
pub(crate) fn require_owner(repo: &gix::Repository, top: &Path, id: &str) -> Result<()> {
    bound(repo, top, id, &crate::change::claim::claim_agent(None)?).map(drop)
}

fn bound(repo: &gix::Repository, top: &Path, id: &str, actor: &str) -> Result<Active> {
    let old = snapshot(repo)
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("missing Task state"))?;
    let tree = repo.find_commit(old)?.tree()?;
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let raw = blob(&tree, &path).map_err(refusal)?;
    let Document::Known(Entry::Task(task)) = Document::read(&raw).map_err(refusal)? else {
        return Err(Error::preflight("unsupported Task"));
    };
    if task.lifecycle == Lifecycle::Abandoned {
        return Err(Error::preflight(format!(
            "Task {id} is abandoned; to go on with it run stw task reopen {id}"
        )));
    }
    let claim = blob(&tree, &format!("claims/{id}.json")).map_err(refusal)?;
    let claim: serde_json::Value = serde_json::from_slice(&claim).map_err(refusal)?;
    let generation = claim["generation"]
        .as_str()
        .ok_or_else(|| Error::preflight("missing generation"))?;
    let base = task
        .base
        .ok_or_else(|| Error::preflight("missing Task base"))?;
    if let Some(holder) = claim["actor"].as_str() {
        if actor != "unknown" && holder != actor && task.lifecycle == Lifecycle::Open {
            return Err(Error::preflight(format!(
                "Task {id} is held by {holder}; to take it over run stw task take {id}"
            )));
        }
    }
    if key(task.id) != id
        || task.lifecycle != Lifecycle::Open
        || claim["task"] != id
        || actor == "unknown"
        || claim["actor"] != actor
        || claim["base"] != base.hex()
        || crate::task::checkout::local(repo, id, generation).as_deref() != Some(top)
    {
        return Err(Error::preflight(
            "expected your active Task in its bound worktree",
        ));
    }
    Ok(Active {
        id: id.into(),
        generation: generation.into(),
        old,
        claim,
        task,
        path,
        unfinished: None,
    })
}

pub(crate) fn active(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    head: ObjectId,
) -> Result<Active> {
    let actor = crate::change::claim::claim_agent(None)?;
    inspect(repo, top, id, head, &actor)
}

/// Reconstruct the Task without locking or publishing. A writer calls this
/// through active under the lease and checks the snapshot again before CAS.
pub(crate) fn inspect(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    head: ObjectId,
    actor: &str,
) -> Result<Active> {
    let mut active = bound(repo, top, id, actor)?;
    let tree = repo.find_commit(active.old)?.tree()?;
    let registration = registered(&tree).map_err(refusal)?;
    let task = &mut active.task;
    let base = task.base.expect("validated Task base");
    let stream = registration
        .streams
        .iter()
        .find(|s| s.id == task.target)
        .ok_or_else(|| Error::preflight("unknown target Stream"))?;
    let tip = repo
        .find_reference(stream.branch.as_str())?
        .peel_to_commit()?
        .id;
    let previous = task
        .records
        .as_ref()
        .ok_or_else(|| Error::preflight("missing Task records"))?;
    let targets = StreamTips {
        local: tip,
        tracking: tracking_tip(repo, &stream.name),
    };
    let recorded = previous.last().copied().unwrap_or(base);
    let (new_base, records, trail) = if !previous.is_empty() && oid(head)? == recorded {
        (base, previous.clone(), Trail::default())
    } else {
        let saved = previous
            .iter()
            .copied()
            .map(object)
            .collect::<Result<Vec<_>>>()?;
        let trail = Trail::read(repo, head, &saved)?;
        validate_replay_target(repo, head, recorded, &targets, &trail)?;
        let kept = after_undo(repo, top, id, &saved, object(base)?)?
            .into_iter()
            .map(oid)
            .collect::<Result<Vec<_>>>()?;
        let tip = kept.last().copied().unwrap_or(base);
        let (new_base, records) = sequence(
            repo,
            &tree,
            &active.path,
            head,
            base,
            tip,
            &targets,
            &kept,
            &trail,
        )?;
        (new_base, records, trail)
    };
    let unfinished = (records.is_empty() && oid(head)? != base).then(|| Unfinished {
        base,
        made: trail.made.last().copied(),
        complete: trail.complete,
    });
    task.base = Some(new_base);
    task.records = Some(records);
    active.unfinished = unfinished;
    Ok(active)
}

impl Active {
    /// A Review can only pin a Record that is both checked by inspect and
    /// actually present in the State tree it will cite as evidence.
    pub(crate) fn review_record(
        &self,
        repo: &gix::Repository,
        record: Oid,
    ) -> Result<(
        ObjectId,
        crate::task_storage::Id,
        Option<crate::task_storage::TaskRef>,
    )> {
        if !self
            .task
            .records
            .as_ref()
            .is_some_and(|records| records.contains(&record))
        {
            return Err(Error::preflight("Record is not part of the active Task"));
        }
        let tree = repo.find_commit(self.old)?.tree()?;
        let raw = blob(&tree, &self.path).map_err(refusal)?;
        let Document::Known(Entry::Task(saved)) = Document::read(&raw).map_err(refusal)? else {
            return Err(Error::preflight("unsupported Task"));
        };
        if saved.id != self.task.id
            || !saved
                .records
                .as_ref()
                .is_some_and(|records| records.contains(&record))
        {
            return Err(Error::preflight(
                "Record ownership is not recorded in Task state",
            ));
        }
        Ok((self.old, saved.id, saved.predecessor))
    }
}

/// Why a Task without Records, whose HEAD left its base, may not finish without one.
struct Unfinished {
    base: Oid,
    made: Option<ObjectId>,
    complete: bool,
}

fn object(id: Oid) -> Result<ObjectId> {
    ObjectId::from_hex(id.hex().as_bytes()).map_err(refusal)
}

pub(super) fn tracking_tip(repo: &gix::Repository, stream: &str) -> Option<ObjectId> {
    let tracking = crate::repo::upstream_of(repo, stream);
    match tracking.full {
        Some(_) => tracking.tip,
        None => repo
            .find_remote("origin")
            .ok()
            .and_then(|_| crate::repo::resolve(repo, &format!("refs/remotes/origin/{stream}"))),
    }
}

pub(super) struct StreamTips {
    pub(super) local: ObjectId,
    pub(super) tracking: Option<ObjectId>,
}

pub(super) fn on_stream(
    repo: &gix::Repository,
    commit: ObjectId,
    tips: &StreamTips,
) -> Result<bool> {
    if crate::repo::is_ancestor(repo, commit, tips.local)? {
        return Ok(true);
    }
    match tips.tracking {
        Some(remote) => crate::repo::is_ancestor(repo, commit, remote),
        None => Ok(false),
    }
}

/// Git records the invocation, including options, before the pull step.
fn replay_step(message: &[u8]) -> Option<&[u8]> {
    if let Some(action) = message.strip_prefix(b"rebase (") {
        return Some(action);
    }
    if !message.starts_with(b"pull ") {
        return None;
    }
    let at = message.windows(2).rposition(|window| window == b" (")?;
    let step = &message[at + 2..];
    [b"start):".as_slice(), b"pick):", b"continue):", b"finish):"]
        .iter()
        .any(|prefix| step.starts_with(prefix))
        .then_some(step)
}

/// A replay target outside the Stream cannot establish Task ownership. This
/// additional check never chooses the base, which comes from the Git graph.
fn validate_replay_target(
    repo: &gix::Repository,
    head: ObjectId,
    recorded: Oid,
    tips: &StreamTips,
    trail: &Trail,
) -> Result<()> {
    let reference = repo.find_reference("HEAD")?;
    let mut log = reference.log_iter();
    let mut cursor = head;
    if let Some(lines) = log.rev()? {
        for line in lines {
            if oid(cursor)? == recorded {
                break;
            }
            let line = line.map_err(refusal)?;
            if line.new_oid != cursor {
                break;
            }
            if replay_step(&line.message).is_some_and(|step| step.starts_with(b"start): checkout "))
            {
                // Git may start a rebase at a commit of this checkout that needs no new pick.
                if trail.made.contains(&cursor) || on_stream(repo, cursor, tips)? {
                    return Ok(());
                }
                return Err(Error::preflight(format!("rebase target {cursor} is outside the Stream and its tracking branch. Saved Task tip: {}. No work was changed. Inspect git status and git reflog show HEAD.", recorded.hex())));
            }
            cursor = line.previous_oid;
        }
    }
    Ok(())
}

/// What this checkout's HEAD reflog tells, read from HEAD back as far as it is unbroken.
#[derive(Default)]
struct Trail {
    /// The commits made here, oldest first.
    made: Vec<ObjectId>,
    /// What replaced a commit here: an amend, a step of a rebase, or a squash.
    next: std::collections::BTreeMap<ObjectId, Vec<ObjectId>>,
    /// Commits a cherry-pick only moved to.
    fast_forwarded: Vec<ObjectId>,
    /// Commits made by a direct, non-fast-forward cherry-pick here.
    cherry_picked: std::collections::BTreeSet<ObjectId>,
    /// The reflog reaches the creation of the checkout.
    complete: bool,
}

/// The longest run of commits one rebase or squash is read for.
const STEPS: usize = 1000;

/// The commits of `tip` down to where `stop` says so, youngest first; `None` when not linear or too long.
fn down(
    repo: &gix::Repository,
    tip: ObjectId,
    mut stop: impl FnMut(ObjectId) -> Result<bool>,
) -> Result<Option<Vec<ObjectId>>> {
    let mut cursor = tip;
    let mut found = Vec::new();
    while !stop(cursor)? {
        // A shallow clone ends before the history does.
        let Ok(commit) = repo.find_commit(cursor) else {
            return Ok(None);
        };
        let mut parents = commit.parent_ids();
        let Some(parent) = parents.next().map(gix::Id::detach) else {
            return Ok(None);
        };
        if parents.next().is_some() || found.len() == STEPS {
            return Ok(None);
        }
        found.push(cursor);
        cursor = parent;
    }
    Ok(Some(found))
}

fn parents_of(repo: &gix::Repository, commit: ObjectId) -> Result<Vec<ObjectId>> {
    Ok(repo
        .find_commit(commit)?
        .parent_ids()
        .map(gix::Id::detach)
        .collect())
}

enum RecordStep {
    Child,
    Replacement,
}

/// Git uses the same reflog action for a replay and an amendment. The
/// graph establishes which relationship the step actually represents.
fn record_step(
    repo: &gix::Repository,
    before: ObjectId,
    after: ObjectId,
) -> Result<Option<RecordStep>> {
    let parents = parents_of(repo, after)?;
    if parents == [before] {
        Ok(Some(RecordStep::Child))
    } else if parents_of(repo, before)? == parents {
        Ok(Some(RecordStep::Replacement))
    } else {
        Ok(None)
    }
}

/// Author and message: what a rebase keeps of a commit.
fn written(repo: &gix::Repository, commit: ObjectId) -> Result<(Vec<u8>, Vec<u8>)> {
    let commit = repo.find_commit(commit)?;
    let author = commit.author()?;
    let mut who = author.name.to_vec();
    for part in [author.email.to_vec(), author.time.as_bytes().to_vec()] {
        who.push(0);
        who.extend(part);
    }
    Ok((who, commit.message_raw()?.to_vec()))
}

/// Whether `new` holds what the commits `parent..old` changed, so that it can stand for them.
fn stands_for(
    repo: &gix::Repository,
    parent: ObjectId,
    old: ObjectId,
    new: ObjectId,
) -> Result<bool> {
    let tree = |id| -> Result<ObjectId> { Ok(repo.find_commit(id)?.tree_id()?.detach()) };
    if tree(new)? == tree(old)? {
        return Ok(true);
    }
    // Commits that cancel each other leave nothing to look for.
    Ok(tree(parent)? != tree(old)? && kept_work(repo, oid(parent)?, oid(old)?, oid(new)?)?)
}

impl Trail {
    /// `saved` are the Records of the Task; a replay of other commits than those and the ones made here stays foreign.
    fn read(repo: &gix::Repository, head: ObjectId, saved: &[ObjectId]) -> Result<Self> {
        let reference = repo.find_reference("HEAD")?;
        let mut log = reference.log_iter();
        let mut steps = Vec::new();
        let mut trail = Self::default();
        let mut cursor = head;
        if let Some(lines) = log.rev()? {
            for line in lines {
                let line = line.map_err(|error| Error::preflight(format!(
                    "cannot read HEAD reflog: {error}; preserve current work and inspect git reflog show HEAD"
                )))?;
                if line.new_oid != cursor {
                    break;
                }
                cursor = line.previous_oid;
                steps.push((line.previous_oid, line.new_oid, line.message));
                if cursor.is_null() {
                    trail.complete = true;
                    break;
                }
            }
        }
        // The commits a running rebase replays, oldest first, and whether a step took one.
        let mut replayed: Vec<(ObjectId, bool)> = Vec::new();
        // Whether that rebase replays a commit this checkout neither made nor saved.
        let mut foreign = false;
        // The tip a reset left and where it went, until a commit holds that work again.
        let mut reset: Option<(ObjectId, ObjectId)> = None;
        for (before, after, message) in steps.into_iter().rev() {
            let step = replay_step(&message);
            if step.is_some_and(|step| step.starts_with(b"start):")) {
                reset = None;
                let onto = after;
                replayed = down(repo, before, |id| crate::repo::is_ancestor(repo, id, onto))?
                    .unwrap_or_default()
                    .into_iter()
                    .rev()
                    .map(|id| (id, false))
                    .collect();
                foreign = replayed
                    .iter()
                    .any(|(id, _)| !trail.made.contains(id) && !saved.contains(id));
                continue;
            }
            if step
                .is_some_and(|step| step.starts_with(b"finish):") || step.starts_with(b"abort):"))
            {
                replayed.clear();
                foreign = false;
                continue;
            }
            if message.starts_with(b"reset:") {
                if before != after {
                    reset = Some((reset.map_or(before, |(tip, _)| tip), after));
                }
                continue;
            }
            if message.starts_with(b"cherry-pick: fast-forward") {
                trail.fast_forwarded.push(after);
                continue;
            }
            // A replay label outside a running replay is not evidence of local work.
            if !produces(&message) || before == after || (step.is_some() && replayed.is_empty()) {
                reset = None;
                continue;
            }
            let Some(relation) = record_step(repo, before, after)? else {
                reset = None;
                continue;
            };
            if message.starts_with(b"cherry-pick:") {
                trail.cherry_picked.insert(after);
            }
            let mut original = None;
            let replaces = matches!(relation, RecordStep::Replacement);
            if replaces {
                trail.replace(before, after);
            }
            // Conflict resolution can finish a fold under the generic
            // continue label. Require the old work to survive in the result.
            if replaces && step.is_some() {
                for (old, taken) in &mut replayed {
                    let parent = parents_of(repo, *old)?;
                    if !*taken && parent.len() == 1 && stands_for(repo, parent[0], *old, after)? {
                        trail.replace(*old, after);
                        *taken = true;
                        original = Some(*old);
                        break;
                    }
                }
            } else if !replayed.is_empty() {
                let new = written(repo, after)?;
                for (old, taken) in &mut replayed {
                    if !*taken && written(repo, *old)? == new {
                        trail.replace(*old, after);
                        *taken = true;
                        original = Some(*old);
                        break;
                    }
                }
            }
            let mine = match original {
                Some(old) => trail.made.contains(&old) || saved.contains(&old),
                None => step.is_none() || !foreign,
            };
            if mine {
                trail.made.push(after);
            }
            if let Some((tip, target)) = reset {
                if let Some(range) = down(repo, tip, |id| Ok(id == target))? {
                    if stands_for(repo, target, tip, after)? {
                        for old in range {
                            // An empty Record is proven by identity or by a replay only.
                            if crate::patch_id::commit_patch_key(repo, old)?.is_some() {
                                trail.replace(old, after);
                            }
                        }
                        reset = None;
                    }
                }
            }
        }
        Ok(trail)
    }

    fn replace(&mut self, old: ObjectId, new: ObjectId) {
        self.next.entry(old).or_default().push(new);
    }

    /// Whether `old`, or what replaced it step by step, is one of `records`.
    fn leads_to(&self, old: ObjectId, records: &[ObjectId]) -> bool {
        let mut seen = std::collections::BTreeSet::new();
        let mut open = vec![old];
        while let Some(id) = open.pop() {
            if records.contains(&id) {
                return true;
            }
            if seen.insert(id) {
                open.extend(self.next.get(&id).into_iter().flatten().copied());
            }
        }
        false
    }
}

/// Whether this checkout's verified history shows `original` replaced by `candidate`.
/// The caller still checks that both Records belong to the relevant Task and revision.
pub(crate) fn proves_record_successor(
    repo: &gix::Repository,
    checkout_head: ObjectId,
    original: ObjectId,
    candidate: ObjectId,
) -> Result<bool> {
    let trail = Trail::read(repo, checkout_head, &[original])?;
    Ok(trail.leads_to(original, &[candidate]))
}

/// The commits above `base` that carry the patch of one saved Record, where one of each does.
fn picked(
    repo: &gix::Repository,
    head: ObjectId,
    base: ObjectId,
    previous: &[ObjectId],
) -> Result<std::collections::BTreeSet<ObjectId>> {
    let mut saved = std::collections::BTreeMap::new();
    for old in previous {
        if let Some(key) = crate::patch_id::commit_patch_key(repo, *old)? {
            *saved.entry(key).or_insert(0) += 1;
        }
    }
    if saved.is_empty() {
        return Ok(Default::default());
    }
    let mut found = std::collections::BTreeMap::new();
    for id in down(repo, head, |id| Ok(id == base))?.unwrap_or_default() {
        if let Some(key) = crate::patch_id::commit_patch_key(repo, id)? {
            found.entry(key).or_insert_with(Vec::new).push(id);
        }
    }
    Ok(found
        .into_iter()
        .filter(|(key, ids)| ids.len() == 1 && saved.get(key) == Some(&1))
        .map(|(_, ids)| ids[0])
        .collect())
}

/// Match a skipped copied Record only to a Stream commit whose source is
/// recorded or uniquely established by the existing cherry-pick trail.
fn integrated_copy_sources(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &str,
    head: ObjectId,
    tips: &StreamTips,
    saved: &[ObjectId],
    picked: &std::collections::BTreeSet<ObjectId>,
    trail: &Trail,
) -> Result<std::collections::BTreeMap<ObjectId, ObjectId>> {
    let task = path
        .rsplit('/')
        .next()
        .and_then(|name| name.strip_suffix(".cbor"))
        .ok_or_else(|| Error::repository("invalid Task path"))?;
    let mut matched = std::collections::BTreeMap::new();
    for &record in saved {
        let origin = format!("origins/{task}/{record}.json");
        let explicit = if tree
            .lookup_entry_by_path(&origin)
            .map_err(refusal)?
            .is_some()
        {
            let raw = blob(tree, &origin).map_err(refusal)?;
            let data: serde_json::Value = serde_json::from_slice(&raw).map_err(refusal)?;
            if data["kind"] != "copied from" {
                return Err(Error::preflight("invalid Record copy origin"));
            }
            let source = data["source"]
                .as_str()
                .ok_or_else(|| Error::preflight("missing Record copy source"))?;
            let id = ObjectId::from_hex(source.as_bytes()).map_err(refusal)?;
            if id.to_string() != source {
                return Err(Error::preflight("invalid Record copy source"));
            }
            Some(id)
        } else {
            None
        };
        if explicit.is_none() && !trail.cherry_picked.contains(&record) {
            continue;
        }
        let Some(patch) = crate::patch_id::commit_patch_key(repo, record)? else {
            continue;
        };
        let sources: Vec<_> = if let Some(source) = explicit {
            vec![source]
        } else if trail.cherry_picked.contains(&record) {
            picked.iter().copied().collect()
        } else {
            continue;
        };
        let mut candidate = None;
        for source in sources {
            if (source == record && explicit.is_none())
                || !on_stream(repo, source, tips)?
                || !crate::repo::is_ancestor(repo, source, head)?
                || crate::patch_id::commit_patch_key(repo, source)?.as_ref() != Some(&patch)
                || (explicit.is_none() && written(repo, source)? != written(repo, record)?)
            {
                continue;
            }
            candidate = Some(source);
            break;
        }
        if let Some(source) = candidate {
            matched.insert(record, source);
        }
    }
    Ok(matched)
}

fn foreign_records(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &str,
) -> Result<std::collections::BTreeMap<Oid, String>> {
    let mut foreign = std::collections::BTreeMap::new();
    for file in tree.traverse().breadthfirst.files()? {
        if file.mode.is_tree()
            || !file.filepath.starts_with(b"tasks/")
            || file.filepath.as_slice() == path.as_bytes()
        {
            continue;
        }
        let bytes = repo.find_blob(file.oid)?;
        let Document::Known(Entry::Task(other)) = Document::read(&bytes.data).map_err(refusal)?
        else {
            return Err(Error::preflight(
                "cannot prove ownership against unsupported Task",
            ));
        };
        let owner = key(other.id);
        for record in other.records.into_iter().flatten() {
            foreign.insert(record, owner.clone());
        }
    }
    Ok(foreign)
}

/// The Records of a running Task: the commits above the point shared with the target Stream, where what this checkout
/// made or saved counts as above it. Every saved Record must be among them, by identity or by a proven replacement.
#[allow(clippy::too_many_arguments)]
fn sequence(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &str,
    head: ObjectId,
    base: Oid,
    recorded: Oid,
    tips: &StreamTips,
    previous: &[Oid],
    trail: &Trail,
) -> Result<(Oid, Vec<Oid>)> {
    let start = object(base)?;
    let saved = previous
        .iter()
        .copied()
        .map(object)
        .collect::<Result<Vec<_>>>()?;
    let mut parent = start;
    for record in &saved {
        if parents_of(repo, *record)? != [parent] {
            return Err(Error::preflight(format!(
                "Record {record} does not follow the saved Record before it; inspect git reflog show HEAD"
            )));
        }
        parent = *record;
    }
    let picked = picked(repo, head, start, &saved)?;
    let integrated = integrated_copy_sources(repo, tree, path, head, tips, &saved, &picked, trail)?;
    let integrated_sources: std::collections::BTreeSet<_> = integrated.values().copied().collect();
    let foreign = foreign_records(repo, tree, path)?;
    let mut found = Vec::new();
    let stop = above_stream(
        repo,
        head,
        start,
        tips,
        &|id| {
            !integrated_sources.contains(&id)
                && (trail.made.contains(&id) || saved.contains(&id) || picked.contains(&id))
        },
        |id| {
            if let Some(owner) = foreign.get(&oid(id)?) {
                return Err(Error::preflight(format!(
                    "Record {id} belongs to another Task {owner}"
                )));
            }
            found.push(id);
            Ok(())
        },
    )?;
    found.reverse();
    if found.is_empty() && integrated.is_empty() {
        if let Some(first) = previous.first() {
            return Err(Error::preflight(format!(
                "Record {} is not represented in the Task sequence; cannot establish Task ownership. Saved Task tip: {}. Preserve HEAD with git branch NAME HEAD, then use git checkout --detach {} to return to the saved Task tip. Inspect git reflog show HEAD before continuing.",
                first.hex(), recorded.hex(), recorded.hex()
            )));
        }
    }
    let back = format!(
        "Preserve current work with git branch backup-task HEAD; from a clean checkout run git checkout --detach {}",
        recorded.hex()
    );
    // Every saved Record, one new commit for one of them at most where only the patch tells.
    for (old, record) in previous.iter().zip(&saved) {
        if trail.leads_to(*record, &found) {
            continue;
        }
        if let Some(key) = crate::patch_id::commit_patch_key(repo, *record)? {
            let mut same = false;
            for id in &found {
                same |= picked.contains(id)
                    && crate::patch_id::commit_patch_key(repo, *id)? == Some(key);
            }
            if same {
                continue;
            }
        }
        if let Some(source) = integrated.get(record) {
            let parents = parents_of(repo, *source)?;
            if parents.len() == 1 && stands_for(repo, parents[0], *source, stop)? {
                continue;
            }
        }
        let reason = if crate::repo::is_ancestor(repo, *record, stop)? {
            "is partially integrated and cannot be represented with intervening Stream work"
        } else {
            "is missing or its replacement is ambiguous (the saved history was shortened)"
        };
        return Err(Error::preflight(format!(
            "Record {} {reason}; the saved Record sequence is retained. Inspect git status. {back} then stw task finish",
            old.hex()
        )));
    }
    // A commit on the Stream or above it is this checkout's work only if it was made or saved here.
    for id in &found {
        if trail.made.contains(id) || saved.contains(id) || picked.contains(id) {
            continue;
        }
        let why = if trail.fast_forwarded.contains(id) {
            "a cherry-pick fast-forward does not establish Task ownership"
        } else {
            "the worktree HEAD reflog cannot confirm this Git history"
        };
        return Err(Error::preflight(format!(
            "{why}: {id}. Saved Task tip: {}. No work was changed. {back}; inspect git reflog show HEAD before continuing.",
            recorded.hex()
        )));
    }
    // Own work that landed below other commits of the Stream would be left out.
    for id in trail.made.iter().rev() {
        if !found.contains(id)
            && !integrated.contains_key(id)
            && !trail.next.contains_key(id)
            && on_stream(repo, *id, tips)?
            && !crate::repo::is_ancestor(repo, *id, start)?
        {
            return Err(Error::preflight(format!(
                "this worktree made an unassigned Record {id} now on the Stream below other commits. Preserve current work with git branch backup-task HEAD; run git checkout --detach {id}, then continue there"
            )));
        }
    }
    let records = found.into_iter().map(oid).collect::<Result<Vec<_>>>()?;
    let current = oid(stop)?;
    if current != base && !(records.is_empty() && oid(head)? == base) {
        if !crate::repo::is_ancestor(repo, start, stop)? {
            return Err(Error::preflight(format!(
                "cannot establish Task ownership at {stop}; saved Task tip is {}. {back}. Inspect git status and git reflog show HEAD before continuing.",
                recorded.hex()
            )));
        }
        return Ok((current, records));
    }
    Ok((base, records))
}

/// The one rule for where a Task's work starts below `head`: at its base, or at the first commit that is already on
/// the Stream and that `own` does not claim. `each` sees every commit above it, youngest first; a history that is not
/// linear is not told.
fn above_stream(
    repo: &gix::Repository,
    head: ObjectId,
    base: ObjectId,
    tips: &StreamTips,
    own: &dyn Fn(ObjectId) -> bool,
    mut each: impl FnMut(ObjectId) -> Result<()>,
) -> Result<ObjectId> {
    let mut cursor = head;
    loop {
        if cursor == base || (!own(cursor) && on_stream(repo, cursor, tips)?) {
            return Ok(cursor);
        }
        each(cursor)?;
        let commit = repo.find_commit(cursor)?;
        let mut parents = commit.parent_ids();
        let parent = parents
            .next()
            .filter(|_| parents.next().is_none())
            .ok_or_else(|| {
                Error::preflight(
                    "ambiguous Git history: expected a linear sequence above the Task base",
                )
            })?;
        cursor = parent.detach();
    }
}

/// What of a checkout is a Task's own work, as a page may say it.
pub(crate) struct Own {
    /// From where files and lines count; `None` when own work and other commits cannot be told apart.
    pub base: Option<ObjectId>,
    /// Commits that are no Record, youngest first; `None` when not to be told.
    pub unassigned: Option<Vec<ObjectId>>,
    /// Stored Records with reflog evidence of a replacement in the unassigned commits.
    pub rewritten: Option<usize>,
    /// The Records' work, replayed here, is on the Stream though stw has not recorded how it got there.
    pub on_stream: bool,
}

/// The most commits a page reads above the Stream.
const OWN: usize = 1000;

/// `head` is the checkout of the Task with the Records `records`, oldest first; `others` are the Records of all
/// Tasks. Reads only.
pub(crate) fn own(
    repo: &gix::Repository,
    stream: &str,
    branch: &str,
    head: ObjectId,
    base: ObjectId,
    records: &[ObjectId],
    others: &std::collections::HashSet<ObjectId>,
) -> Own {
    let unknown = |on_stream| Own {
        base: None,
        unassigned: None,
        rewritten: None,
        on_stream,
    };
    let recorded = records.last().copied().unwrap_or(base);
    if head == recorded {
        return Own {
            base: Some(base),
            unassigned: Some(Vec::new()),
            rewritten: Some(0),
            on_stream: false,
        };
    }
    let Some(local) = crate::repo::resolve(repo, branch) else {
        return unknown(false);
    };
    let tips = StreamTips {
        local,
        tracking: tracking_tip(repo, stream),
    };
    let read = Trail::read(repo, head, records).and_then(|trail| {
        let picked = picked(repo, head, base, records)?;
        Ok((trail, picked))
    });
    let Ok((trail, picked)) = read else {
        return unknown(false);
    };
    let mut above = Vec::new();
    let Ok(stop) = above_stream(
        repo,
        head,
        base,
        &tips,
        &|id| trail.made.contains(&id) || records.contains(&id) || picked.contains(&id),
        |cursor| {
            if above.len() == OWN {
                return Err(Error::preflight("too many commits"));
            }
            above.push(cursor);
            Ok(())
        },
    ) else {
        return unknown(false);
    };
    // Every Record found again, here under its own or another hash.
    let replayed_all =
        !records.is_empty() && records.iter().all(|record| trail.leads_to(*record, &above));
    let kept = stop == base || records.contains(&stop);
    if !kept {
        if !crate::repo::is_ancestor(repo, base, stop).unwrap_or(false) {
            return unknown(false);
        }
        // The checkout itself is on the Stream: its commits and the Stream's look the same.
        if above.is_empty() && !records.is_empty() {
            return unknown(replayed(repo, head, recorded).unwrap_or(false));
        }
    }
    let mut from = if kept { base } else { stop };
    let foreign = |id: &ObjectId| others.contains(id) && !records.contains(id);
    // Another Task's commits below the own ones move the start up; above them nothing can be told apart.
    if let Some(first) = above.iter().position(foreign) {
        if !above[first..].iter().all(foreign) {
            return unknown(false);
        }
        from = above[first];
        above.truncate(first);
    }
    above.retain(|id| !records.contains(id));
    let rewritten = if above.is_empty() {
        0
    } else {
        records
            .iter()
            .filter(|id| trail.leads_to(**id, &above))
            .count()
    };
    Own {
        base: Some(from),
        rewritten: Some(rewritten),
        unassigned: Some(above),
        on_stream: replayed_all && on_stream(repo, head, &tips).unwrap_or(false),
    }
}

/// Whether the worktree HEAD reflog leads from `from` to `head` through steps that make local work.
fn replayed(repo: &gix::Repository, head: ObjectId, from: ObjectId) -> Result<bool> {
    let reference = repo.find_reference("HEAD")?;
    let mut log = reference.log_iter();
    let mut cursor = head;
    if let Some(lines) = log.rev()? {
        for line in lines {
            let line = line.map_err(refusal)?;
            if line.new_oid != cursor || !produces(&line.message) {
                break;
            }
            if record_step(repo, line.previous_oid, line.new_oid)?.is_none() {
                return Ok(false);
            }
            if line.previous_oid == from {
                return Ok(true);
            }
            cursor = line.previous_oid;
        }
    }
    Ok(false)
}

/// Whether a reflog message stands for a step that makes local work.
fn produces(message: &[u8]) -> bool {
    !message.starts_with(b"cherry-pick: fast-forward")
        && (message.starts_with(b"commit:")
            || message.starts_with(b"commit (")
            || replay_step(message).is_some_and(|step| {
                !step.starts_with(b"start):")
                    && !step.starts_with(b"reset):")
                    && !step.starts_with(b"finish):")
                    && !step.starts_with(b"abort):")
            })
            || message.starts_with(b"cherry-pick:")
            || message.starts_with(b"revert:")
            || message.starts_with(b"am:"))
}

/// The saved Records as the journaled undos left them: an undone commit leaves the list, and an
/// undone replacement gives way to the Record it replaced. Git adds its own replacements later.
pub(crate) fn after_undo(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    records: &[ObjectId],
    base: ObjectId,
) -> Result<Vec<ObjectId>> {
    let history = crate::journal::list(repo).map_err(refusal)?;
    let worktree = crate::output::p2s(top);
    let undone: Vec<(ObjectId, ObjectId)> = history
        .iter()
        .filter(|op| {
            op.change == id
                && op.is_head()
                && op.worktree == worktree
                && crate::undo::is_undone(&history, op)
        })
        .flat_map(|op| op.completed())
        .filter_map(|e| {
            let parse = |v: &Option<String>| ObjectId::from_hex(v.as_ref()?.as_bytes()).ok();
            Some((parse(&e.before)?, parse(&e.after)?))
        })
        .collect();
    let mut kept = records.to_vec();
    // Two undone replacements can name each other; no Record is looked at twice.
    let mut seen = std::collections::BTreeSet::new();
    while let Some(&last) = kept.last() {
        if !seen.insert(last) {
            break;
        }
        let below = kept.len().checked_sub(2).map_or(base, |at| kept[at]);
        let mut before = undone.iter().filter(|(_, after)| *after == last);
        if before.clone().any(|(before, _)| *before == below) {
            kept.pop();
        } else if let Some((old, _)) = before
            .find(|(before, _)| parents_of(repo, *before).is_ok_and(|parents| parents == [below]))
        {
            *kept.last_mut().expect("a Record") = *old;
        } else {
            break;
        }
    }
    Ok(kept)
}

/// A replacement may add unrelated files, but every change made by the
/// collapsed range must survive, including deletions, modes and symlinks.
fn kept_work(repo: &gix::Repository, parent: Oid, old: Oid, new: Oid) -> Result<bool> {
    let files = |id| crate::record::git::files_of(&repo.find_commit(object(id)?)?.tree()?);
    let before = files(parent)?;
    let previous = files(old)?;
    let replacement = files(new)?;
    Ok(before.keys().chain(previous.keys()).all(|path| {
        before.get(path) == previous.get(path) || previous.get(path) == replacement.get(path)
    }))
}

impl Active {
    fn latest(&self, repo: &gix::Repository, top: &Path) -> Result<ObjectId> {
        let current = snapshot(repo)
            .map_err(refusal)?
            .ok_or_else(|| Error::preflight("missing Task state"))?;
        if crate::task::checkout::local(repo, &self.id, &self.generation).as_deref() != Some(top) {
            return Err(Error::preflight("Task binding changed during commit"));
        }
        if current != self.old {
            let old = repo.find_commit(self.old)?.tree()?;
            let tree = repo.find_commit(current)?.tree()?;
            for path in [&self.path, &format!("claims/{}.json", self.id)] {
                if blob(&old, path).map_err(refusal)? != blob(&tree, path).map_err(refusal)? {
                    return Err(Error::preflight("Task or claim changed during commit"));
                }
            }
        }
        let tree = repo.find_commit(current)?.tree()?;
        let foreign = foreign_records(repo, &tree, &self.path)?;
        if let Some((id, owner)) = self
            .task
            .records
            .iter()
            .flatten()
            .find_map(|id| foreign.get(id).map(|owner| (id, owner)))
        {
            return Err(Error::preflight(format!(
                "Record {} belongs to another Task {owner}; no Task state was changed",
                id.hex()
            )));
        }
        Ok(current)
    }

    pub(crate) fn check(&self, repo: &gix::Repository, top: &Path) -> Result<()> {
        self.latest(repo, top).map(|_| ())
    }

    /// The finish refusals before creating the evidence, reading only.
    pub(crate) fn can_finish(
        &self,
        repo: &gix::Repository,
        head: ObjectId,
        no_change: bool,
    ) -> Result<Option<(Oid, &[Oid])>> {
        let base = self
            .task
            .base
            .ok_or_else(|| Error::preflight("missing Task base"))?;
        let records = self
            .task
            .records
            .as_ref()
            .ok_or_else(|| Error::preflight("missing Task Records"))?;
        if records.last().copied().unwrap_or(base) != oid(head)? {
            return Err(Error::preflight("Task head changed while finishing"));
        }
        if let Some(unfinished) = &self.unfinished {
            let base = unfinished.base.hex();
            if let Some(made) = unfinished.made {
                return Err(Error::preflight(format!(
                    "this worktree made an unassigned Record {made} that HEAD does not hold. To finish with it, run git checkout --detach {made}, then stw task finish. To finish without it, run git checkout --detach {base}, then stw task finish --no-change"
                )));
            }
            if !unfinished.complete {
                return Err(Error::preflight(format!(
                    "cannot establish Task worktree history; to finish without a Record run git checkout --detach {base}, then stw task finish --no-change"
                )));
            }
        }
        if records.is_empty() && !no_change {
            return Ok(None);
        }
        if no_change {
            let tree = repo.find_commit(self.old)?.tree()?;
            if !super::save::unchanged(&tree, &self.id, &self.task)? {
                return Err(Error::preflight(
                    "Task has new Records; finish without --no-change",
                ));
            }
        }
        Ok(Some((base, records)))
    }

    /// Close the caller's active Task and protect its final Git head in the State history.
    pub(crate) fn finish(
        self,
        repo: &gix::Repository,
        top: &Path,
        head: ObjectId,
        no_change: bool,
    ) -> Result<String> {
        let (base, records) = self.can_finish(repo, head, no_change)?.ok_or_else(|| {
            Error::preflight("no Records to finish; use stw task finish --no-change")
        })?;
        let actor = self.claim["actor"]
            .as_str()
            .ok_or_else(|| Error::preflight("missing Task author"))?;
        let event = super::save::Finish {
            version: 1,
            task: self.id.clone(),
            actor: actor.to_owned(),
            generation: self.generation.clone(),
            base: base.hex(),
            head: oid(head)?.hex(),
            records: records.iter().map(Oid::hex).collect(),
            evidence: random_id().map_err(refusal)?.0,
            at: gix::date::Time::now_local_or_utc().seconds,
            no_change,
        };
        let task_data = Entry::Task(self.task.clone()).bytes().map_err(refusal)?;
        for attempt in 0..32 {
            let current = self.latest(repo, top)?;
            let tree = repo.find_commit(current)?.tree()?;
            super::land::require_no_open_landing(&tree, &self.id)?;
            if no_change && !super::save::unchanged(&tree, &self.id, &self.task)? {
                return Err(Error::preflight("saved revision changed while finishing"));
            }
            let original = repo.find_commit(self.old)?.tree()?;
            let pointer = format!("finished/{}/current.json", self.id);
            let before = original
                .lookup_entry_by_path(pointer.as_str())
                .map_err(refusal)?
                .map(|e| e.id().detach());
            let now = tree
                .lookup_entry_by_path(pointer.as_str())
                .map_err(refusal)?
                .map(|e| e.id().detach());
            if before != now {
                return Err(Error::preflight("finish evidence changed while finishing"));
            }
            if super::save::publish_finish(
                repo,
                current,
                &tree,
                &self.path,
                task_data.clone(),
                &event,
                head,
            )? {
                return Ok(self.generation.clone());
            }
            std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
        }
        Err(contention(repo))
    }

    /// Check the exact proposed owner before touching the checkout. The State
    /// transaction repeats both checks on its latest snapshot after moving HEAD.
    pub(crate) fn check_copy(
        &self,
        repo: &gix::Repository,
        top: &Path,
        head: ObjectId,
        source: ObjectId,
    ) -> Result<()> {
        let tree = repo.find_commit(self.latest(repo, top)?)?.tree()?;
        if let Some(owner) = foreign_records(repo, &tree, &self.path)?.get(&oid(head)?) {
            return Err(Error::preflight(format!(
                "Record {head} belongs to another Task {owner}; copy onto a different parent"
            )));
        }
        self.copy_origin(&tree, head, source)?;
        Ok(())
    }

    fn copy_origin(
        &self,
        tree: &gix::Tree<'_>,
        head: ObjectId,
        source: ObjectId,
    ) -> Result<(String, Vec<u8>)> {
        let path = format!("origins/{}/{head}.json", self.id);
        let bytes = serde_json::to_vec(&serde_json::json!({
            "kind": "copied from",
            "source": source.to_string(),
        }))
        .map_err(refusal)?;
        if tree.lookup_entry_by_path(&path).map_err(refusal)?.is_some()
            && blob(tree, &path).map_err(refusal)? != bytes
        {
            return Err(Error::preflight(
                "different origin already recorded for this Record",
            ));
        }
        Ok((path, bytes))
    }

    /// Remember that the changes of `source` were put into the worktree of this
    /// Task without a commit, so that its contributors stay known.
    pub(crate) fn note_applied(
        &self,
        repo: &gix::Repository,
        top: &Path,
        source: ObjectId,
    ) -> Result<()> {
        let path = format!("applied/{}/{source}.json", self.id);
        let bytes = serde_json::to_vec(&serde_json::json!({
            "kind": "applied from",
            "source": source.to_string(),
        }))
        .map_err(refusal)?;
        for attempt in 0..32 {
            let current = self.latest(repo, top)?;
            let tree = repo.find_commit(current)?.tree()?;
            if tree.lookup_entry_by_path(&path).map_err(refusal)?.is_some() {
                return Ok(());
            }
            let entry = (path.clone(), bytes.clone());
            if publish(repo, Some(current), &tree, [entry], "apply Record")? {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
        }
        Err(contention(repo))
    }

    /// Only the last own Record above the target Stream can be replaced.
    pub(crate) fn require_replacement(
        &self,
        repo: &gix::Repository,
        before: ObjectId,
    ) -> Result<()> {
        if self
            .task
            .records
            .as_ref()
            .and_then(|records| records.last())
            .copied()
            != Some(oid(before)?)
        {
            return Err(Error::preflight(format!(
                "{before} is not the last own Record of this Task"
            )));
        }
        if parents_of(repo, before)?.len() != 1 {
            return Err(Error::preflight(
                "the last Record must have exactly one parent",
            ));
        }
        let tree = repo.find_commit(self.old)?.tree()?;
        let registration = registered(&tree).map_err(refusal)?;
        let stream = registration
            .streams
            .iter()
            .find(|stream| stream.id == self.task.target)
            .ok_or_else(|| Error::preflight("unknown target Stream"))?;
        let tip = repo
            .find_reference(stream.branch.as_str())?
            .peel_to_commit()?
            .id;
        let tips = StreamTips {
            local: tip,
            tracking: tracking_tip(repo, &stream.name),
        };
        if on_stream(repo, before, &tips)? {
            return Err(Error::preflight(format!(
                "Record {before} is already on the Stream"
            )));
        }
        Ok(())
    }

    pub(crate) fn replace(
        mut self,
        repo: &gix::Repository,
        top: &Path,
        before: ObjectId,
        head: ObjectId,
    ) -> Result<()> {
        self.check(repo, top)?;
        self.require_replacement(repo, before)?;
        if parents_of(repo, before)? != parents_of(repo, head)?
            || !proves_record_successor(repo, head, before, head)?
        {
            return Err(Error::preflight(
                "cannot prove replacement of the last own Record",
            ));
        }
        *self
            .task
            .records
            .as_mut()
            .expect("active task")
            .last_mut()
            .expect("own Record") = oid(head)?;
        self.publish_records(repo, top, head, None)
    }

    pub(crate) fn advance(
        self,
        repo: &gix::Repository,
        top: &Path,
        before: ObjectId,
        head: ObjectId,
    ) -> Result<()> {
        self.advance_from(repo, top, before, head, None)
    }

    pub(crate) fn advance_from(
        mut self,
        repo: &gix::Repository,
        top: &Path,
        before: ObjectId,
        head: ObjectId,
        source: Option<ObjectId>,
    ) -> Result<()> {
        self.check(repo, top)?;
        if !repo
            .find_commit(head)?
            .parent_ids()
            .map(gix::Id::detach)
            .eq([before])
        {
            return Err(Error::preflight("unexpected commit parent"));
        }
        self.task
            .records
            .as_mut()
            .expect("active task")
            .push(oid(head)?);
        self.publish_records(repo, top, head, source)
    }

    fn publish_records(
        mut self,
        repo: &gix::Repository,
        top: &Path,
        head: ObjectId,
        source: Option<ObjectId>,
    ) -> Result<()> {
        let data = Entry::Task(self.task.clone()).bytes().map_err(refusal)?;
        self.claim["base"] = self.task.base.expect("active base").hex().into();
        let binding = serde_json::to_vec(&self.claim).map_err(refusal)?;
        for attempt in 0..32 {
            let current = self.latest(repo, top)?;
            let tree = repo.find_commit(current)?.tree()?;
            let task = (self.path.clone(), data.clone());
            let claim = (format!("claims/{}.json", self.id), binding.clone());
            let published = if let Some(source) = source {
                let origin = self.copy_origin(&tree, head, source)?;
                publish(
                    repo,
                    Some(current),
                    &tree,
                    [task, claim, origin],
                    "copy Record",
                )
            } else {
                publish(
                    repo,
                    Some(current),
                    &tree,
                    [task, claim],
                    "record Task work",
                )
            }?;
            if published {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
        }
        Err(contention(repo))
    }
}

#[cfg(test)]
mod classification_tests {
    use super::produces;

    #[test]
    fn replay_positioning_does_not_create_local_work() {
        for message in [
            b"rebase (start): checkout main".as_slice(),
            b"rebase (reset): moving to an existing commit",
            b"rebase (finish): returning to main",
            b"rebase (abort): returning to main",
            b"pull --rebase origin main (start): checkout tip",
            b"pull --rebase origin main (finish): returning to main",
        ] {
            assert!(
                !produces(message),
                "positioning is not new work: {}",
                String::from_utf8_lossy(message)
            );
        }
        for message in [
            b"rebase (pick): a change".as_slice(),
            b"rebase (continue): a change",
            b"rebase (reword): a change",
            b"rebase (squash): a change",
            b"rebase (fixup): a change",
            b"pull --rebase origin main (pick): a change",
            b"commit: a change",
            b"am: a change",
        ] {
            assert!(
                produces(message),
                "recorded work stays recognized: {}",
                String::from_utf8_lossy(message)
            );
        }
    }
}
