//! A checkout is private until the metadata CAS publishes its binding and Task together.
use super::*;
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::task_storage::{Lifecycle, Oid};

pub(crate) struct Started {
    pub id: String,
    pub worktree: String,
    pub base: String,
}

pub(crate) fn start(id: &str) -> Result<Started> {
    let repo = open()?;
    let actor = crate::change::claim::claim_agent(None)?;
    if actor == "unknown" {
        return Err(Error::preflight("set STW_ACTOR to start a Task"));
    }
    let old = snapshot(&repo)
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("run stw init first"))?;
    let tree = repo
        .find_commit(old)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    let state = registered(&tree).map_err(refusal)?;
    let path = format!("tasks/{}/{id}.cbor", id.get(..2).unwrap_or_default());
    if id.len() != 21
        || !id
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a full Task ID"));
    }
    let raw = blob(&tree, &path).map_err(refusal)?;
    let Document::Known(Entry::Task(mut task)) = Document::read(&raw).map_err(refusal)? else {
        return Err(Error::preflight("unsupported Task"));
    };
    let claim = format!("claims/{id}.json");
    if key(task.id) != id
        || task.lifecycle != Lifecycle::Open
        || task.base.is_some()
        || tree
            .lookup_entry_by_path(&claim)
            .map_err(refusal)?
            .is_some()
    {
        return Err(Error::preflight("expected a planned, unclaimed Task"));
    }
    let stream = state
        .streams
        .iter()
        .find(|s| s.id == task.target)
        .ok_or_else(|| Error::preflight("unknown target Stream"))?;
    let base = repo
        .find_reference(stream.branch.as_str())
        .map_err(refusal)?
        .peel_to_commit()
        .map_err(refusal)?
        .id;
    let oid = Oid::Sha1(base.as_slice().try_into().map_err(refusal)?);
    task.base = Some(oid);
    task.records = Some(vec![]);
    let data = Entry::Task(task).bytes().map_err(refusal)?;
    let root = repo.common_dir().canonicalize().map_err(refusal)?;
    let main = root
        .parent()
        .ok_or_else(|| Error::preflight("missing repository root"))?;
    let generation = key(random_id().map_err(refusal)?);
    let dir = main.join(".worktrees");
    std::fs::create_dir_all(&dir)?;
    if dir.symlink_metadata()?.file_type().is_symlink() {
        return Err(Error::preflight("refusing a symlinked worktree directory"));
    }
    let target = dir.join(format!("{id}-{generation}"));
    let worktree = target
        .to_str()
        .ok_or_else(|| Error::preflight("expected a UTF-8 worktree path"))?
        .to_owned();
    let hex = Hex40::parse(&oid.hex()).ok_or_else(|| Error::preflight("expected SHA-1"))?;
    std::fs::create_dir(&target)?;
    let added = git_runner::shared().run(
        main,
        Op::Worktree(WorktreeOp::AddWorktree {
            path: worktree.clone(),
            base: hex,
            checkout: true,
        }),
    );
    if let Err(e) = added {
        let _ = std::fs::remove_dir(&target);
        return Err(Error::repository(format!("git worktree add: {e}")));
    }
    let binding = serde_json::json!({"task":id,"actor":actor,"generation":generation,"worktree":worktree,"base":oid.hex()});
    let result = publish(
        &repo,
        Some(old),
        &tree,
        [(path, data), (claim, binding.to_string().into_bytes())],
        &format!("Start Task {id}"),
    );
    if !matches!(result, Ok(true)) {
        git_runner::shared()
            .run(
                main,
                Op::Worktree(WorktreeOp::RemoveWorktree {
                    path: worktree.clone(),
                    force: false,
                }),
            )
            .map_err(|e| Error::repository(format!("start failed; inspect {worktree}: {e}")))?;
        result?;
        return Err(Error::preflight(
            "metadata changed while starting the Task; retry",
        ));
    }
    Ok(Started {
        id: id.into(),
        worktree,
        base: oid.hex(),
    })
}
