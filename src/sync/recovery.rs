//! An interruption can leave HEAD at the new tip while the index still names
//! the old files. Check the existing undo journal before an equality shortcut.
use crate::journal::{self, Journal, Planned, RefKind, STATE_PREPARED};
use crate::{output::p2s, status};

fn refusal(path: &std::path::Path) -> String {
    format!("lock {}: another program may still be running or an update was interrupted. Stop and check the writers. Make a backup of the checkout and Git directory before setting a verified stale lock aside; then inspect git status and retry",path.display())
}

pub(super) fn guard(r: &gix::Repository, apply: bool) -> Result<(), String> {
    let work = r
        .workdir()
        .ok_or("missing checkout")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let mut locks = vec![
        r.index_path().with_file_name("index.lock"),
        r.common_dir().join("packed-refs.lock"),
        r.git_dir().join("HEAD.lock"),
    ];
    if let Some(name) = r.head_name().map_err(|e| e.to_string())? {
        let mut path = r
            .common_dir()
            .join(name.as_bstr().to_string())
            .into_os_string();
        path.push(".lock");
        locks.push(path.into());
    }
    for path in locks {
        if path
            .try_exists()
            .map_err(|e| format!("{}: {e}", path.display()))?
        {
            return Err(refusal(&path));
        }
    }
    let Some(current) = r
        .head()
        .map_err(|e| e.to_string())?
        .id()
        .map(|id| id.detach())
    else {
        return Ok(());
    };
    let head = current.to_string();
    let (records, damaged) =
        journal::list_checked(r).map_err(|why| format!("journal-failed: {why}"))?;
    if let Some(why) = damaged
        .iter()
        .find(|msg| msg.contains("pull-") || msg.contains("sync-"))
    {
        return Err(format!(
            "cannot verify a previous update: {why}; inspect stw oplog operations before retrying"
        ));
    }
    for op in records.into_iter().filter(|op| {
        op.state == STATE_PREPARED
            && matches!(op.command.as_str(), "sync" | "pull")
            && op.undone_by.is_empty()
    }) {
        for entry in op
            .refs
            .iter()
            .filter(|entry| entry.moved && entry.after.as_deref() == Some(head.as_str()))
        {
            if std::fs::canonicalize(&entry.worktree).is_ok_and(|path| path != work) {
                continue;
            }
            // Once both the index and checked-out files agree with the new HEAD,
            // a killed writer that missed only the completion record is harmless.
            // Never fix up a dirty checkout or clear somebody else's lock.
            let state = status::changes_opts(r, false, true).map_err(|e| e.to_string())?;
            let previous = entry.before.as_deref().ok_or("missing previous Record")?;
            let tree = |id: &str| {
                let oid = gix::ObjectId::from_hex(id.as_bytes()).map_err(|e| e.to_string())?;
                r.find_commit(oid)
                    .map_err(|e| e.to_string())?
                    .tree()
                    .map_err(|e| e.to_string())
            };
            let paths = super::fast_forward::tree_changes(r, &tree(previous)?, &tree(&head)?)
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|change| state.paths.contains(&change.path))
                .map(|change| format!("{:?}", change.path.to_string()))
                .collect::<Vec<_>>();
            if !paths.is_empty() {
                let joined = paths.join(", ");
                let shown = if joined.chars().count() > 512 {
                    format!("{}...", joined.chars().take(509).collect::<String>())
                } else {
                    joined
                };
                return Err(format!("interrupted {}: HEAD moved but index or files differ at {}. Keep a backup of your work. Inspect git diff --name-only --no-renames {} HEAD and git diff HEAD. Save your own edits separately before continuing. Only for a file without your own edits, run git --literal-pathspecs restore --source=HEAD --staged --worktree -- 'PATH' with its shell-quoted path, then retry",op.id,shown,previous));
            }
            if apply {
                let mut writer = Journal::from_record(r, op.clone());
                writer.complete(r)?;
            }
        }
    }
    Ok(())
}

pub(super) fn prepare(
    r: &gix::Repository,
    branch: Option<&str>,
    before: gix::ObjectId,
    after: gix::ObjectId,
) -> Result<Journal, String> {
    let here = r
        .workdir()
        .ok_or("missing checkout")?
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let mut writer = Journal::begin(r, journal::new_id("pull"), "pull", &here, "");
    writer.prepare_refs(
        r,
        &[Planned {
            name: branch.map_or_else(|| "HEAD".into(), |name| format!("refs/heads/{name}")),
            before: Some(before),
            after: Some(after),
            moved: true,
            worktree: p2s(&here),
            kind: branch.is_none().then_some(RefKind::Head),
        }],
    )?;
    Ok(writer)
}
