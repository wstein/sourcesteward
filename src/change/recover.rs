//! Recover a private autostash pin in a new checkout at its original head.
use super::*;
use std::fmt::Write as _;

pub(super) const PREFIX: &str = "refs/stw/autostash/";

struct Pin {
    name: String,
    oid: ObjectId,
    stamp: String,
}

pub(super) fn timestamp(suffix: &str) -> Option<&str> {
    let stamp = if let Some((target, tail)) = suffix.rsplit_once("-stash-") {
        if !crate::journal::valid_id(target) {
            return None;
        }
        tail
    } else {
        suffix.strip_prefix("stash-")?
    };
    (stamp.is_ascii() && crate::journal::valid_id(&format!("stash-{stamp}"))).then(|| &stamp[..16])
}

pub(super) fn run(
    ctx: &Ctx,
    typed: &str,
    selected: Option<&str>,
    list: bool,
    drop: Option<&str>,
) -> Result<Report> {
    // A pin can outlive the Change and its worktree. Only an abbreviated
    // name needs the Change index. A branch undo has no Change of its own.
    let id = if edits::standalone(typed) {
        typed.to_owned()
    } else if let Some(full) = id::normalize(typed).filter(|s| id::is_canonical(s)) {
        full
    } else {
        ctx.resolve_for_write(typed)?
    };
    let _guard = if list || (edits::standalone(&id) && drop.is_none()) {
        None
    } else {
        Some(edits::guard(ctx, &id)?)
    };
    let prefix = format!("{PREFIX}{id}/");
    let mut pins = Vec::new();
    for (name, oid) in ctx.refs_below(&prefix)? {
        let Some(stamp) = name.strip_prefix(&prefix).and_then(timestamp) else {
            continue;
        };
        pins.push(Pin {
            stamp: stamp.into(),
            name,
            oid,
        });
    }
    pins.sort_by(|a, b| (&b.stamp, &b.name).cmp(&(&a.stamp, &a.name)));
    let inspect = format!("stw change recover {id} --list");
    if list {
        let mut report = Report::new("listed");
        report.field("id", json!(id));
        let mut rows = Vec::new();
        for pin in &pins {
            let _ = writeln!(report.text, "{}  {}", pin.name, pin.oid);
            rows.push(json!({"ref":pin.name,"oid":pin.oid.to_string()}));
            report.next(
                format!("stw change recover {id} {}", pin.name),
                "recover this pin in a new worktree",
            );
        }
        if pins.is_empty() {
            report.text = format!("{id}: no autostash pins\n");
        }
        report.field("pins", json!(rows));
        return Ok(report);
    }
    let missing = || {
        Refusal::new(
            "autostash-not-found",
            format!("no matching autostash pin for {id}"),
            &inspect,
        )
    };
    let pin = match drop.or(selected) {
        Some(name) => pins.iter().find(|p| p.name == name).ok_or_else(missing)?,
        None => {
            let latest = pins.first().ok_or_else(missing)?;
            if pins.get(1).is_some_and(|p| p.stamp == latest.stamp) {
                return Err(Refusal::new(
                    "ambiguous-autostash",
                    "several pins have the same latest timestamp; name the full ref",
                    inspect,
                ));
            }
            latest
        }
    };
    let mut report = Report::new("done");
    report.field("id", json!(id));
    report.field("ref", json!(pin.name));
    report.field("oid", json!(pin.oid.to_string()));
    if drop.is_some() {
        if !edits::standalone(&id) {
            super::repair::require_owner(ctx, &id, "drops a recovery pin")?;
        }
        ctx.update_refs_for(&[(pin.name.clone(), Some(pin.oid), None)], "change recover")?;
        report.writes = vec!["local-ref"];
        report.text = format!("dropped {}  {}\n", pin.name, pin.oid);
        return Ok(report);
    }
    let parent = validate(ctx, &pin.name, pin.oid, &inspect)?;
    let hex = |oid: ObjectId| {
        Hex40::parse(&oid.to_string())
            .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))
    };
    let base = hex(parent)?;
    let oid = hex(pin.oid)?;
    let _repo = ctx.repo_lock()?;
    let root = ctx.worktrees();
    let leaf = pin.name.rsplit('/').next().unwrap_or_default();
    let path = root.join(format!("stw-recover-{leaf}"));
    let dir = path
        .to_str()
        .ok_or_else(|| Refusal::failed("the repository path is not UTF-8"))?;
    if !root.try_exists()? {
        fs::create_dir(&root)?;
    }
    if !fs::symlink_metadata(&root)?.is_dir() {
        return Err(Refusal::new(
            "unsafe-recovery-directory",
            format!("{} must be a real directory", root.display()),
            inspect,
        ));
    }
    if let Err(e) = fs::create_dir(&path) {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            return Err(Refusal::new(
                "recovery-exists",
                format!(
                    "{} already exists; the pin is kept. Inspect both layers and save any edits. If this is a clean recovery worktree, use git worktree remove on it, then retry stw change recover {id} {}",
                    path.display(), pin.name
                ),
                inspect,
            ));
        }
        return Err(e.into());
    }
    let fail = |message: String, advice: String| Refusal {
        writes: vec!["worktree", "file"],
        ..Refusal::new(
            "recovery-failed",
            format!("{message}; {advice}; {} is still pinned", pin.name),
            &inspect,
        )
    };
    let added = git_runner::shared().run(
        &ctx.main,
        Op::Worktree(WorktreeOp::AddWorktree {
            path: dir.into(),
            base,
            checkout: true,
        }),
    );
    if let Err(error) = added {
        // Only the empty directory reserved by this attempt. Preserve a
        // partial checkout and the ref on any failure.
        let _ = fs::remove_dir(&path);
        let advice = if matches!(path.try_exists(), Ok(false)) {
            format!(
                "check git worktree list for a stale registration, then retry stw change recover {id} {}",
                pin.name
            )
        } else {
            format!("inspect {dir}")
        };
        return Err(fail(error.to_string(), advice));
    }
    let _ = crate::tidy_apply::ensure_worktrees_excluded(&ctx.repo);
    let apply = WorktreeOp::ApplyStash { oid };
    if edits::linked_unverified(&id) {
        // A sync or undo pin was captured using checkout conversion. Use the
        // new recovery checkout's conversion rather than forcing LF.
        git_runner::shared().run_sync_pin(&path, apply)
    } else {
        git_runner::shared().run(&path, Op::Worktree(apply))
    }
    .map_err(|e| fail(e.to_string(), format!("inspect {dir}")))?;
    report.field("worktree", json!(dir));
    report.field("head", json!(parent.to_string()));
    report.writes = vec!["worktree", "file"];
    report.text = format!(
        "recovered {}\nworktree   {dir}\nhead       {parent}\n",
        pin.name
    );
    report.next(
        format!("stw change recover {id} --drop {}", pin.name),
        "remove the pin only after checking both layers",
    );
    Ok(report)
}

pub(super) fn validate(ctx: &Ctx, name: &str, oid: ObjectId, inspect: &str) -> Result<ObjectId> {
    // A pin made by "git stash create" has exactly two parents. Its
    // index is a commit on the pre-move HEAD. Validate before allocating a path.
    let bad = || {
        Refusal::new(
            "invalid-autostash",
            format!("{} is not a two-layer stash on the original head", name),
            inspect,
        )
    };
    let saved = ctx.repo.find_commit(oid).map_err(|_| bad())?;
    let mut parents = saved.parent_ids();
    let parent = parents.next().ok_or_else(bad)?.detach();
    let index = ctx
        .repo
        .find_commit(parents.next().ok_or_else(bad)?)
        .map_err(|_| bad())?;
    if parents.next().is_some() || !index.parent_ids().map(|p| p.detach()).eq([parent]) {
        return Err(bad());
    }
    ctx.repo.find_commit(parent)?.tree()?;
    index.tree()?;
    saved.tree()?;
    Ok(parent)
}
