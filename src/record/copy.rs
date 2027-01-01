//! Copy one Record to a detached Task. The replay stays in memory until all checks pass.
use super::domain::{FileStore, Step};
use super::git::{self, Checkout, GitFiles};
use crate::error::{Error, Result};
use crate::git_runner::{self, Hex40, Op};
use gix::{objs::Write as _, ObjectId};

fn failed(error: impl std::fmt::Display) -> Error {
    Error::repository(error.to_string())
}

pub(crate) struct Applied {
    pub tree: ObjectId,
    pub head: Option<ObjectId>,
    pub operation: Option<String>,
}

/// Writes that succeeded before a later step failed. Refusals during planning
/// have neither a checkout effect nor an operation identifier.
#[derive(Default)]
pub(crate) struct Progress {
    pub writes: Vec<String>,
    pub operation: Option<String>,
}

pub(super) const PENDING: &str = "stw-copy-pending";

/// Recovery runs under the same Task lease as commit, finish and file edits.
/// The worktree-local pointer names a prepared journal entry, not a source
/// inferred from commit text, which a user may have edited or duplicated.
pub(super) fn recover(
    top: &std::path::Path,
    admin: &std::path::Path,
    progress: &mut Progress,
) -> Result<()> {
    use crate::task_storage::store::commit;
    let marker = admin.join(PENDING);
    if !marker.try_exists()? {
        return Ok(());
    }
    let repo = crate::repo::open(top)?;
    let blocked = || {
        Error::preflight(
            "incomplete Record copy; preserve HEAD and inspect git status before continuing",
        )
    };
    let mut lease = crate::git_runner::open_owner_marker(&marker)?;
    lease.try_lock().map_err(failed)?;
    use std::os::unix::fs::MetadataExt;
    let meta = lease.metadata()?;
    if !meta.is_file() || meta.uid() != crate::git_runner::effective_user_id() || meta.len() > 256 {
        return Err(blocked());
    }
    let mut id = String::new();
    std::io::Read::read_to_string(&mut lease, &mut id)?;
    let record = crate::journal::load(&repo, &id)
        .map_err(failed)?
        .ok_or_else(blocked)?;
    let [edge] = record.refs.as_slice() else {
        return Err(blocked());
    };
    let task = commit::binding(&repo)?;
    if record.change != task
        || record.worktree != crate::output::p2s(top)
        || edge.name != "HEAD"
        || !repo.head()?.is_detached()
    {
        return Err(blocked());
    }
    let before = ObjectId::from_hex(edge.before.as_deref().ok_or_else(blocked)?.as_bytes())?;
    let after = ObjectId::from_hex(edge.after.as_deref().ok_or_else(blocked)?.as_bytes())?;
    let prefix = format!("Record {after} copied from ");
    let source = record
        .notes
        .iter()
        .find_map(|s| s.strip_prefix(&prefix))
        .ok_or_else(blocked)?;
    let source = ObjectId::from_hex(source.as_bytes())?;
    let actual = repo.head_id()?.detach();
    // A Git commit may have followed the copy before the next stw write.
    // Only the copied edge belongs to this journal. Normal Task discovery
    // picks up any later Records once its immediate origin is durable.
    let adopted = actual != before && crate::repo::is_ancestor(&repo, after, actual)?;
    let mut journal = crate::journal::Journal::from_record(&repo, record);
    if adopted {
        // A crash after the State CAS needs only journal completion.
        let path = format!("origins/{task}/{after}.json");
        let state = repo
            .find_reference(crate::task_storage::store::STATE)?
            .peel_to_commit()?
            .tree()?;
        if state.lookup_entry_by_path(path.as_str())?.is_none() {
            let active = commit::active(&repo, top, &task, before)?;
            active.advance_from(&repo, top, before, after, Some(source))?;
            progress.writes.push("Task".into());
        } else {
            let active = commit::active(&repo, top, &task, after)?;
            active.check_copy(&repo, top, after, source)?;
        }
    } else {
        commit::require_owner(&repo, top, &task)?;
    }
    if journal.rec.refs[0].state == crate::journal::STATE_PREPARED {
        let state = if adopted {
            crate::journal::STATE_COMPLETED
        } else {
            crate::journal::STATE_FAILED
        };
        journal
            .finish_ref(&repo, 0, state, adopted.then_some(after))
            .map_err(failed)?;
    }
    journal.finish().map_err(failed)?;
    std::fs::remove_file(marker)?;
    if !adopted {
        let reason = if actual == before {
            "interrupted"
        } else {
            "abandoned"
        };
        eprintln!("warning: closed {reason} Record copy {after} at HEAD {actual}; files and index preserved. Inspect git status.");
    }
    Ok(())
}

/// read-tree may remove a clean tracked file for a directory or vice versa.
/// Inspect every child of a directory it would replace, including ignored ones.
fn check_destination(top: &std::path::Path, path: &str, tracked: &git::Files) -> Result<()> {
    let blocked = |entry: &std::path::Path| {
        Error::preflight(format!(
            "cannot replace private path {}; preserve it before copying",
            entry.display()
        ))
    };
    let path = std::path::Path::new(path);
    for parent in path.ancestors().skip(1) {
        match top.join(parent).symlink_metadata() {
            Ok(meta) if !meta.is_dir() => {
                if meta.is_file() && tracked.contains_key(parent.as_os_str().as_encoded_bytes()) {
                    // The leaf cannot exist below this file. Git verifies its
                    // contents against the index before replacing it.
                    return Ok(());
                }
                return Err(blocked(parent));
            }
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    let mut pending = vec![path.to_owned()];
    while let Some(entry) = pending.pop() {
        let disk = top.join(&entry);
        let meta = match disk.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        let name = entry.as_os_str().as_encoded_bytes();
        if meta.is_dir() {
            let mut prefix = name.to_vec();
            prefix.push(b'/');
            if !tracked
                .range(prefix.clone()..)
                .next()
                .is_some_and(|(key, _)| key.starts_with(&prefix))
            {
                return Err(blocked(&entry));
            }
            for child in std::fs::read_dir(disk)? {
                pending.push(entry.join(child?.file_name()));
            }
        } else if !tracked.contains_key(name) {
            return Err(blocked(&entry));
        }
    }
    Ok(())
}

pub(crate) fn apply(
    mut checkout: Checkout,
    source: ObjectId,
    no_commit: bool,
    progress: &mut Progress,
) -> Result<Applied> {
    let repo = &checkout.repo;
    let top = &checkout.top;
    let head = repo.head_id()?.detach();
    let task = checkout
        .task
        .take()
        .ok_or_else(|| Error::preflight("copy requires an active Task"))?;
    if !GitFiles::new(top.clone()).changes(&[])?.is_empty() {
        return Err(Error::preflight(
            "the worktree has local edits; keep them before copying",
        ));
    }
    if repo.git_dir().join("HEAD.lock").try_exists()? {
        return Err(Error::preflight(
            "HEAD is locked; wait for the other Git operation before copying",
        ));
    }
    if !no_commit
        && repo
            .common_dir()
            .join(format!("{}.lock", crate::task_storage::store::STATE))
            .try_exists()?
    {
        return Err(Error::preflight(
            "Task state is locked; wait for the other writer before copying",
        ));
    }
    let mut memory = crate::replay::sandbox(repo).map_err(failed)?;
    let author = if no_commit {
        repo.find_commit(source)?.author()?.to_owned()?
    } else {
        crate::replay::configured_committer(repo, gix::date::Time::now_local_or_utc())
            .map_err(failed)?
    };
    let step = crate::replay::replay_commit(&memory, source, head, &author).map_err(|error| {
        use crate::replay::ReplayError;
        match error {
            ReplayError::RootCommit(_) | ReplayError::MergeCommit(_) => {
                Error::preflight(error.to_string())
            }
            _ => failed(error),
        }
    })?;
    let result = step.new.ok_or_else(|| {
        if step.conflicts.is_empty() {
            return Error::preflight("the Task already contains this change");
        }
        let paths = crate::replay::conflict_paths(&step).join(", ");
        Error::preflight(format!("conflict in {paths}. Nothing changed. To resolve it here, run git cherry-pick {source} and resolve the conflicting paths in this Task"))
    })?;
    let tree = memory.find_commit(result)?.tree_id()?.detach();
    let before = repo.find_commit(head)?.tree_id()?.detach();
    if tree == before {
        return Err(Error::preflight("the Task already contains this change"));
    }
    // read-tree protects ordinary untracked files. Check ignored paths as well.
    let tracked = git::recorded(repo)?;
    let after = git::files_of(&memory.find_tree(tree)?)?;
    let index = repo.index_or_empty()?;
    let mut ignores = repo.excludes(
        &index,
        None,
        gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped,
    )?;
    for entry in index.entries() {
        use gix::index::entry::Flags;
        if entry
            .flags
            .intersects(Flags::SKIP_WORKTREE | Flags::ASSUME_VALID)
        {
            return Err(Error::preflight(
                "the index hides local edits; inspect git ls-files -v before copying",
            ));
        }
    }
    let mut added = Vec::new();
    let mut changed = Vec::new();
    for (name, (mode, _)) in &after {
        if tracked.get(name) == after.get(name) {
            continue;
        }
        let path = String::from_utf8(name.clone())
            .map_err(|_| Error::preflight("cannot track a non-UTF-8 copy path"))?;
        if tracked.contains_key(name) {
            changed.push(path);
        } else {
            if no_commit && ignores.at_path(&path, None)?.is_excluded() {
                return Err(Error::preflight(format!(
                    "ignored copy destination {path}; inspect git check-ignore"
                )));
            }
            check_destination(top, &path, &tracked)?;
            added.push(path);
        }

        let path = git::key(name.clone());
        if *mode == 0o160000 || git::linked(top, &path) {
            return Err(Error::preflight(format!(
                "cannot safely replace {}",
                git::shown(&path)
            )));
        }
    }
    for (name, (mode, _)) in &tracked {
        if !after.contains_key(name) && *mode == 0o160000 {
            return Err(Error::preflight(
                "cannot remove a submodule by copying a Record",
            ));
        }
    }
    let replacement = if source != result && !no_commit {
        let signed = crate::commit_write::Signer::load(repo)?.seal(&memory, &[result])?;
        signed.get(&result).copied().unwrap_or(result)
    } else {
        result
    };
    if no_commit {
        task.check(repo, top)?;
    } else {
        task.check_copy(repo, top, replacement, source)?;
    }
    if !repo.head()?.is_detached() || repo.head_id()?.detach() != head {
        return Err(Error::preflight("Task HEAD moved during copy"));
    }
    if let Some(mut objects) = memory.objects.take_object_memory() {
        for (_, (kind, data)) in objects.drain() {
            if !no_commit || kind != gix::objs::Kind::Commit {
                repo.objects.write_buf(kind, &data).map_err(failed)?;
            }
        }
    }
    let hex = |id: ObjectId| {
        Hex40::parse(&id.to_string()).ok_or_else(|| Error::preflight("expected a SHA-1 object"))
    };
    let marker = repo.git_dir().join(PENDING);
    let op = if no_commit {
        None
    } else {
        let id = crate::journal::new_id("commit");
        let mut log = crate::journal::Journal::begin(repo, id, "commit", top, "");
        log.rec.change = crate::task_storage::store::commit::binding(repo)?;
        log.rec
            .notes
            .push(format!("Record {replacement} copied from {source}"));
        let entry = log
            .prepare_ref(
                repo,
                "HEAD",
                Some(head),
                Some(replacement),
                false,
                &crate::output::p2s(top),
            )
            .map_err(failed)?;
        progress.operation = Some(log.id().to_owned());
        let mut pending = tempfile::NamedTempFile::new_in(repo.git_dir())?;
        std::io::Write::write_all(&mut pending, log.id().as_bytes())?;
        crate::journal::sync_file(pending.as_file())?;
        pending.persist_noclobber(&marker).map_err(failed)?;
        crate::journal::sync_file(&std::fs::File::open(repo.git_dir())?)?;
        Some((log, entry))
    };
    crate::journal::pause_point("copy-before-checkout");
    // A replay, signing or journal preparation can take time. In particular,
    // read-tree will overwrite a newly arrived ignored path without warning.
    for path in &added {
        if let Err(error) = check_destination(top, path, &tracked) {
            if op.is_some() {
                recover(top, repo.git_dir(), progress)?;
            }
            return Err(error);
        }
    }
    let checkout_result = git_runner::shared()
        .run(
            top,
            Op::LandCheckout {
                before: hex(before)?,
                after: hex(tree)?,
            },
        )
        .map_err(failed);
    if let Err(error) = checkout_result {
        // read-tree may have applied only part of the checkout. Never reset
        // over a concurrent edit. Report only effects that can be observed.
        if GitFiles::new(top.clone())
            .changes(&[])
            .is_ok_and(|paths| !paths.is_empty())
        {
            progress.writes.push("worktree".into());
        }
        if repo
            .index_or_empty()
            .is_ok_and(|current| current.entries() != index.entries())
        {
            progress.writes.push("index".into());
        }
        return Err(error);
    }
    progress.writes.extend(["worktree".into(), "index".into()]);
    if let Some((mut journal, entry)) = op {
        crate::journal::pause_point("copy-before-head");
        move_tip(repo, head, replacement, source)?;
        progress.writes.push("HEAD".into());
        crate::journal::pause_point("copy-after-head");
        task.advance_from(repo, top, head, replacement, Some(source))
            .map_err(|e| Error::repository(format!(
                "HEAD moved to {replacement}; keep it. After fixing the metadata error, stw commit will recover the copy: {e}"
            )))?;
        if !progress.writes.iter().any(|name| name == "Task") {
            progress.writes.push("Task".into());
        }
        journal
            .finish_ref(
                repo,
                entry,
                crate::journal::STATE_COMPLETED,
                Some(replacement),
            )
            .and_then(|_| journal.finish())
            .map_err(failed)?;
        std::fs::remove_file(marker)?;
        return Ok(Applied {
            tree,
            head: Some(replacement),
            operation: Some(journal.id().to_owned()),
        });
    }
    // Keep removals registered, but do not freeze editable contents in the index.
    let mut store = GitFiles::new(top.clone());
    if !changed.is_empty() {
        store.apply(Step::Restore, &changed)?;
    }
    if !added.is_empty() {
        store.apply(Step::Untrack, &added)?;
        store.copied_intent(added)?;
    }
    Ok(Applied {
        tree,
        head: None,
        operation: None,
    })
}

/// Match the detached tip itself, never a branch it may have switched to.
fn move_tip(repo: &gix::Repository, old: ObjectId, new: ObjectId, source: ObjectId) -> Result<()> {
    use gix::refs::{
        transaction::{Change, LogChange, PreviousValue, RefEdit, RefLog},
        Target,
    };
    let update = RefEdit {
        name: "HEAD".try_into()?,
        deref: false,
        change: Change::Update {
            log: LogChange {
                mode: RefLog::AndReference,
                force_create_reflog: true,
                message: format!("commit: copy {source}").into(),
            },
            expected: PreviousValue::MustExistAndMatch(Target::Object(old)),
            new: Target::Object(new),
        },
    };
    repo.edit_reference(update).map_err(|e| {
        Error::repository(format!(
            "files applied, but HEAD changed or is locked: {e}; inspect git status"
        ))
    })?;
    Ok(())
}
