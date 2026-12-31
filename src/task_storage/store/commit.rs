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

pub(crate) fn active(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    head: ObjectId,
) -> Result<Active> {
    let old = snapshot(repo)
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("missing Task state"))?;
    let tree = repo.find_commit(old)?.tree()?;
    let registration = registered(&tree).map_err(refusal)?;
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let raw = blob(&tree, &path).map_err(refusal)?;
    let Document::Known(Entry::Task(mut task)) = Document::read(&raw).map_err(refusal)? else {
        return Err(Error::preflight("unsupported Task"));
    };
    let claim = blob(&tree, &format!("claims/{id}.json")).map_err(refusal)?;
    let claim: serde_json::Value = serde_json::from_slice(&claim).map_err(refusal)?;
    let generation = claim["generation"]
        .as_str()
        .ok_or_else(|| Error::preflight("missing generation"))?;
    let actor = crate::change::claim::claim_agent(None)?;
    let base = task
        .base
        .ok_or_else(|| Error::preflight("missing Task base"))?;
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
    validate_replay_target(repo, head, recorded, &targets)?;
    let (new_base, records) = if !previous.is_empty() && oid(head)? == recorded {
        (base, previous.clone())
    } else {
        sequence(repo, &tree, &path, head, base, recorded, &targets, previous)?
    };
    reconcile(repo, top, id, previous, &records, base, new_base, &targets)?;
    task.base = Some(new_base);
    task.records = Some(records);
    Ok(Active {
        id: id.into(),
        generation: generation.into(),
        old,
        claim,
        task,
        path,
    })
}

fn object(id: Oid) -> Result<ObjectId> {
    ObjectId::from_hex(id.hex().as_bytes()).map_err(refusal)
}

fn tracking_tip(repo: &gix::Repository, stream: &str) -> Option<ObjectId> {
    let tracking = crate::repo::upstream_of(repo, stream);
    match tracking.full {
        Some(_) => tracking.tip,
        None => repo
            .find_remote("origin")
            .ok()
            .and_then(|_| crate::repo::resolve(repo, &format!("refs/remotes/origin/{stream}"))),
    }
}

struct StreamTips {
    local: ObjectId,
    tracking: Option<ObjectId>,
}

fn on_stream(repo: &gix::Repository, commit: ObjectId, tips: &StreamTips) -> Result<bool> {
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
                if on_stream(repo, cursor, tips)? {
                    return Ok(());
                }
                return Err(Error::preflight(format!("rebase target {cursor} is outside the Stream and its tracking branch. Saved Task tip: {}. No work was changed. Inspect git status and git reflog show HEAD.", recorded.hex())));
            }
            cursor = line.previous_oid;
        }
    }
    Ok(())
}

/// A contiguous replay of every saved Record proves the old Stream tip even if
/// the Stream has since advanced to include the replayed work.
fn replayed_base(
    repo: &gix::Repository,
    head: ObjectId,
    previous: &[Oid],
    tips: &StreamTips,
) -> Result<Option<Oid>> {
    if previous.is_empty() {
        return Ok(None);
    }
    let reference = repo.find_reference("HEAD")?;
    let mut log = reference.log_iter();
    let Some(lines) = log.rev()? else {
        return Ok(None);
    };
    let mut cursor = head;
    let mut picks = Vec::new();
    let mut seen_replay = false;
    for line in lines {
        let line = line.map_err(refusal)?;
        if line.new_oid != cursor {
            return Ok(None);
        }
        if replay_step(&line.message).is_some_and(|step| step.starts_with(b"start): checkout ")) {
            if oid(line.previous_oid)? != *previous.last().expect("nonempty")
                || picks.len() != previous.len()
                || !on_stream(repo, cursor, tips)?
            {
                return Ok(None);
            }
            let mut keys = std::collections::BTreeSet::new();
            for (old, new) in previous.iter().rev().zip(&picks) {
                let Some(old_key) = crate::patch_id::commit_patch_key(repo, object(*old)?)? else {
                    return Ok(None);
                };
                if !keys.insert(old_key)
                    || crate::patch_id::commit_patch_key(repo, *new)? != Some(old_key)
                {
                    return Ok(None);
                }
            }
            return Ok(Some(oid(cursor)?));
        }
        let pick = replay_step(&line.message).is_some_and(|step| step.starts_with(b"pick):"));
        if pick {
            seen_replay = true;
            picks.push(cursor);
        } else if seen_replay || !line.message.starts_with(b"commit:") {
            return Ok(None);
        }
        let commit = repo.find_commit(cursor)?;
        let mut parents = commit.parent_ids();
        if parents.next().map(|id| id.detach()) != Some(line.previous_oid)
            || parents.next().is_some()
        {
            return Ok(None);
        }
        cursor = line.previous_oid;
    }
    Ok(None)
}

fn foreign_records(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &str,
) -> Result<std::collections::BTreeSet<Oid>> {
    let mut foreign = std::collections::BTreeSet::new();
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
        foreign.extend(other.records.into_iter().flatten());
    }
    Ok(foreign)
}

/// Walk only the linear work above the point shared with the target Stream.
fn sequence(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &str,
    head: ObjectId,
    base: Oid,
    recorded: Oid,
    tips: &StreamTips,
    previous: &[Oid],
) -> Result<(Oid, Vec<Oid>)> {
    let empty_task = previous.is_empty();
    let replay_anchor = replayed_base(repo, head, previous, tips)?;
    let foreign = foreign_records(repo, tree, path)?;
    let mut records = Vec::new();
    let stop = above_stream(
        repo,
        head,
        object(base)?,
        tips,
        replay_anchor.map(object).transpose()?,
        |cursor| {
            let current = oid(cursor)?;
            if foreign.contains(&current) {
                return Err(Error::preflight(format!(
                    "Record {cursor} belongs to another Task"
                )));
            }
            records.push(current);
            Ok(())
        },
    )?;
    records.reverse();
    let current = oid(stop)?;
    if current == base {
        return Ok((base, records));
    }
    if empty_task && records.is_empty() && local_unassigned(repo, head, object(base)?)? {
        return Err(Error::preflight(
            "this worktree made an unassigned Record now on the Stream; inspect git reflog show HEAD before continuing",
        ));
    }
    if !records.is_empty()
        && records.len() < previous.len()
        && crate::repo::is_ancestor(repo, object(previous[0])?, stop)?
    {
        return Err(Error::preflight(format!(
            "Record {} is partially integrated; the saved Record sequence is retained. The Stream contains intervening work. Inspect git status and preserve current work with git branch backup-task HEAD; from a clean checkout run git checkout --detach {} then stw task finish",
            previous[0].hex(), recorded.hex()
        )));
    }
    if (records.is_empty() && !empty_task) || !crate::repo::is_ancestor(repo, object(base)?, stop)?
    {
        return Err(Error::preflight(format!(
            "cannot establish Task ownership at {stop}; saved Task tip is {}. Preserve HEAD with git branch NAME HEAD, then use git checkout --detach {} to return to the saved Task tip. Inspect git status and git reflog show HEAD before continuing.",
            recorded.hex(), recorded.hex()
        )));
    }
    Ok((current, records))
}

/// A contiguous chain of local Git writes is evidence of unassigned work, not a Stream update.
fn local_unassigned(repo: &gix::Repository, head: ObjectId, base: ObjectId) -> Result<bool> {
    let reference = repo.find_reference("HEAD")?;
    let mut log = reference.log_iter();
    let Some(lines) = log.rev()? else {
        return Ok(false);
    };
    let mut cursor = head;
    for line in lines {
        let line = line.map_err(refusal)?;
        if line.new_oid != cursor || !line.message.starts_with(b"commit:") {
            return Ok(false);
        }
        let commit = repo.find_commit(cursor)?;
        let mut parents = commit.parent_ids();
        if parents.next().map(|id| id.detach()) != Some(line.previous_oid)
            || parents.next().is_some()
        {
            return Ok(false);
        }
        if line.previous_oid == base {
            return Ok(true);
        }
        cursor = line.previous_oid;
    }
    Ok(false)
}

/// The one rule for where a Task's work starts below `head`: at its base, or at the first commit that is already on
/// the Stream. `each` sees every commit above it, youngest first; a history that is not linear is not told.
fn above_stream(
    repo: &gix::Repository,
    head: ObjectId,
    base: ObjectId,
    tips: &StreamTips,
    replayed: Option<ObjectId>,
    mut each: impl FnMut(ObjectId) -> Result<()>,
) -> Result<ObjectId> {
    let mut cursor = head;
    loop {
        if cursor == base
            || replayed == Some(cursor)
            || (replayed.is_none() && on_stream(repo, cursor, tips)?)
        {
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
        on_stream,
    };
    let recorded = records.last().copied().unwrap_or(base);
    if head == recorded {
        return Own {
            base: Some(base),
            unassigned: Some(Vec::new()),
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
    let previous: Vec<Oid> = match records.iter().copied().map(oid).collect() {
        Ok(records) => records,
        Err(_) => return unknown(false),
    };
    let replay_anchor = match replayed_base(repo, head, &previous, &tips)
        .and_then(|base| base.map(object).transpose())
    {
        Ok(base) => base,
        Err(_) => return unknown(false),
    };
    let mut above = Vec::new();
    let Ok(stop) = above_stream(repo, head, base, &tips, replay_anchor, |cursor| {
        if above.len() == OWN {
            return Err(Error::preflight("too many commits"));
        }
        above.push(cursor);
        Ok(())
    }) else {
        return unknown(false);
    };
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
    Own {
        base: Some(from),
        unassigned: Some(above),
        on_stream: replay_anchor.is_some() && on_stream(repo, head, &tips).unwrap_or(false),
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
            || message.starts_with(b"commit (amend):")
            || replay_step(message).is_some()
            || message.starts_with(b"cherry-pick:")
            || message.starts_with(b"revert:"))
}

/// A journaled undo is already effective when Git adds replacement commits.
fn after_undo<'a>(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    mut previous: &'a [Oid],
    base: Oid,
) -> Result<&'a [Oid]> {
    let history = crate::journal::list(repo).map_err(refusal)?;
    while let Some((last, rest)) = previous.split_last() {
        let from = last.hex();
        let to = rest.last().copied().unwrap_or(base).hex();
        if !history.iter().any(|op| {
            op.change == id
                && op.is_head()
                && !op.undone_by.is_empty()
                && op.worktree == crate::output::p2s(top)
                && op
                    .completed()
                    .any(|e| e.before.as_ref() == Some(&to) && e.after.as_ref() == Some(&from))
        }) {
            break;
        }
        previous = rest;
    }
    Ok(previous)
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

fn reconcile(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    previous: &[Oid],
    records: &[Oid],
    base: Oid,
    new_base: Oid,
    tips: &StreamTips,
) -> Result<()> {
    let head = records.last().copied().unwrap_or(new_base);
    let was_empty = previous.is_empty();
    if was_empty && records.is_empty() {
        // The graph established this new base on the Stream. There is no
        // Task work whose ownership or retention needs reconciling.
        return Ok(());
    }
    if head == previous.last().copied().unwrap_or(base) {
        return Ok(());
    }
    let previous = after_undo(repo, top, id, previous, base)?;
    let old_head = previous.last().copied().unwrap_or(base);
    let proof_base = if was_empty { new_base } else { old_head };
    if head == old_head {
        return Ok(());
    }
    let shortened = records.len() < previous.len();
    let equivalent_squash = shortened
        && !records.is_empty()
        && repo.find_commit(object(old_head)?)?.tree_id()?
            == repo.find_commit(object(head)?)?.tree_id()?;
    // Read HEAD in this linked worktree. A linear history alone does not prove that
    // this checkout made the commits: a plain checkout of a foreign tip is linear too.
    let reference = repo.find_reference("HEAD")?;
    let mut log = reference.log_iter();
    let mut cursor = head;
    let mut replay_started = false;
    if let Some(lines) = log.rev()? {
        for line in lines {
            let line = line.map_err(refusal)?;
            if oid(line.new_oid)? != cursor {
                break;
            }
            let prior = oid(line.previous_oid)?;
            if line.message.starts_with(b"cherry-pick: fast-forward") {
                return Err(Error::preflight("a cherry-pick fast-forward does not establish Task ownership; check git reflog show HEAD"));
            }
            let produced = produces(&line.message);
            // A reset alone proves nothing. Its immediate replacement must
            // be a local commit retaining all work above the reset target.
            let squash_reset = line.message.starts_with(b"reset:")
                && prior == old_head
                && (cursor == base || previous.contains(&cursor))
                && (cursor == new_base || records.contains(&cursor))
                && cursor != head
                && kept_work(repo, cursor, old_head, head)?;
            if !produced && !squash_reset {
                break;
            }
            let replay = replay_step(&line.message);
            if was_empty && replay.is_some_and(|step| step.starts_with(b"start):")) {
                if on_stream(repo, object(prior)?, tips)? {
                    return Ok(());
                }
                replay_started = true;
            }
            if was_empty
                && replay_started
                && replay.is_none()
                && on_stream(repo, object(prior)?, tips)?
            {
                return Ok(());
            }
            if prior == proof_base
                && !(was_empty && replay.is_some())
                && (!shortened || equivalent_squash || squash_reset)
            {
                return Ok(());
            }
            cursor = prior;
        }
    }
    let recorded = old_head.hex();
    let why = if shortened {
        "Git history shortened this Task"
    } else {
        "the worktree HEAD reflog cannot confirm this Git history"
    };
    Err(Error::preflight(format!(
        "{why}. Saved Task tip: {recorded}. No work was changed. Preserve the current HEAD with git branch backup-task HEAD; inspect git status and git reflog show HEAD before continuing."
    )))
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
        if self
            .task
            .records
            .iter()
            .flatten()
            .any(|id| foreign.contains(id))
        {
            return Err(Error::preflight(
                "a Record belongs to another Task; no Task state was changed",
            ));
        }
        Ok(current)
    }

    pub(crate) fn check(&self, repo: &gix::Repository, top: &Path) -> Result<()> {
        self.latest(repo, top).map(|_| ())
    }

    /// Close the caller's active Task and protect its final Git head in the State history.
    pub(crate) fn finish(
        self,
        repo: &gix::Repository,
        top: &Path,
        head: ObjectId,
        no_change: bool,
    ) -> Result<String> {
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
        if records.is_empty() && !no_change {
            return Err(Error::preflight(
                "no Records to finish; use stw task finish --no-change",
            ));
        }
        if !records.is_empty() && no_change {
            return Err(Error::preflight(
                "Task has Records; finish without --no-change",
            ));
        }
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

    pub(crate) fn advance(
        mut self,
        repo: &gix::Repository,
        top: &Path,
        before: ObjectId,
        head: ObjectId,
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
        let data = Entry::Task(self.task.clone()).bytes().map_err(refusal)?;
        self.claim["base"] = self.task.base.expect("active base").hex().into();
        let binding = serde_json::to_vec(&self.claim).map_err(refusal)?;
        for attempt in 0..32 {
            let current = self.latest(repo, top)?;
            let tree = repo.find_commit(current)?.tree()?;
            if publish(
                repo,
                Some(current),
                &tree,
                [
                    (self.path.clone(), data.clone()),
                    (format!("claims/{}.json", self.id), binding.clone()),
                ],
                "record Task work",
            )? {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
        }
        Err(contention(repo))
    }
}
