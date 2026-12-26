//! Keep a private Git stash per dirty worktree until both layers have returned.
use super::{land, store::Ctx, Refusal, Report, Result};
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use gix::ObjectId;
use serde_json::json;
use std::path::Path;

#[derive(clap::Args, Clone, Copy)]
pub(super) struct Options {
    /// Carry tracked edits and the index across the move (default: rebase.autoStash)
    #[arg(long, overrides_with = "no_autostash")]
    autostash: bool,
    /// Require clean worktrees even when rebase.autoStash is set
    #[arg(long, overrides_with = "autostash")]
    no_autostash: bool,
}

impl Options {
    pub(super) fn enabled(self, ctx: &Ctx) -> bool {
        self.choose(ctx.repo.config_snapshot().boolean("rebase.autoStash"))
    }

    fn choose(self, configured: Option<bool>) -> bool {
        self.autostash || (!self.no_autostash && configured == Some(true))
    }
}

pub(super) fn check(
    ctx: &Ctx,
    ws: &Path,
    admin: &Path,
    head: ObjectId,
    look: &str,
    enabled: bool,
) -> Result<()> {
    match land::require_prepare_worktree(ctx, ws, admin, head, look) {
        Err(err) if enabled && err.code == "uncommitted-work" => Ok(()),
        result => result,
    }
}

fn git(ws: &Path, op: WorktreeOp) -> Result<Vec<u8>> {
    git_runner::shared()
        .run(ws, Op::Worktree(op))
        .map(|out| out.stdout)
        .map_err(|error| Refusal::failed(format!("autostash in {}: {error}", ws.display())))
}

#[derive(Clone, Copy)]
pub(super) struct Move<'a> {
    pub id: &'a str,
    pub ws: &'a Path,
    pub old: ObjectId,
    pub new: ObjectId,
}

impl Move<'_> {
    pub fn preview(&self, repo: &gix::Repository) -> Result<()> {
        let target = repo.find_commit(self.new)?.tree()?;
        // Parking uses HEAD. A staged deletion may have a loose replacement
        // even when that file is absent from the incoming tree.
        let original = repo.find_commit(self.old)?.tree()?;
        for ignored in [false, true] {
            let loose = git(self.ws, WorktreeOp::Untracked { ignored })?;
            for file in loose.split(|b| *b == 0).filter(|p| !p.is_empty()) {
                if obstructs(&target, file)? || obstructs(&original, file)? {
                    return Err(Refusal::new(
                        "untracked-in-the-way",
                        format!(
                            "{}: move {} aside before replay",
                            self.id,
                            String::from_utf8_lossy(file)
                        ),
                        format!("stw change show {}", self.id),
                    ));
                }
            }
        }
        Ok(())
    }
}

fn obstructs(tree: &gix::Tree<'_>, file: &[u8]) -> Result<bool> {
    let parts = file.split(|b| *b == b'/').collect::<Vec<_>>();
    for end in 1..=parts.len() {
        if let Some(entry) = tree.lookup_entry(parts[..end].iter().copied())? {
            if end == parts.len() || !entry.mode().is_tree() {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

struct Backup<'a> {
    item: Move<'a>,
    name: String,
    oid: ObjectId,
    paths: Vec<String>,
}

fn tracked(ws: &Path) -> Result<Vec<String>> {
    let status = git(ws, WorktreeOp::StatusAll)?;
    let mut names = Vec::new();
    let mut parts = status.split(|b| *b == 0);
    while let Some(row) = parts.next().filter(|row| !row.is_empty()) {
        if row.starts_with(b"?? ") {
            continue;
        }
        let mut path = |bytes: &[u8]| -> Result<()> {
            names.push(
                String::from_utf8(bytes.to_vec())
                    .map_err(|_| Refusal::failed("autostash needs UTF-8 paths"))?,
            );
            Ok(())
        };
        path(&row[3..])?;
        if row[..2].iter().any(|b| matches!(b, b'R' | b'C')) {
            path(
                parts
                    .next()
                    .ok_or_else(|| Refusal::failed("incomplete rename"))?,
            )?;
        }
    }
    Ok(names)
}

fn capture(ws: &Path) -> Result<ObjectId> {
    let output = git(ws, WorktreeOp::CreateStash)?;
    String::from_utf8_lossy(&output)
        .trim()
        .parse()
        .map_err(|_| {
            Refusal::failed(format!(
                "could not capture tracked edits in {}",
                ws.display()
            ))
        })
}

impl Backup<'_> {
    fn restore(&self) -> Result<()> {
        let oid =
            Hex40::parse(&self.oid.to_string()).ok_or_else(|| Refusal::failed("expected SHA-1"))?;
        git(self.item.ws, WorktreeOp::ApplyStash { oid })?;
        Ok(())
    }

    fn park(&self, ctx: &Ctx) -> Result<()> {
        if layers(ctx, capture(self.item.ws)?)? != layers(ctx, self.oid)? {
            return Err(Refusal::failed("local work changed during autostash"));
        }
        git(
            self.item.ws,
            WorktreeOp::RestorePaths {
                paths: self.paths.clone(),
            },
        )?;
        if !tracked(self.item.ws)?.is_empty() {
            return Err(Refusal::failed("tracked work remains after autostash"));
        }
        Ok(())
    }
}

fn layers(ctx: &Ctx, oid: ObjectId) -> Result<(ObjectId, ObjectId, ObjectId)> {
    let saved = ctx.repo.find_commit(oid)?;
    let mut parents = saved.parent_ids();
    let mut parent = || {
        parents
            .next()
            .map(|one| one.detach())
            .ok_or_else(|| Refusal::failed("incomplete stash"))
    };
    Ok((
        parent()?,
        ctx.repo.find_commit(parent()?)?.tree_id()?.detach(),
        saved.tree_id()?.detach(),
    ))
}

// Check both merges before asking Git to touch the real index. A conflict
// in the second layer must not leave the first one half restored.
fn applicable(ctx: &Ctx, backup: &Backup<'_>) -> Result<bool> {
    use gix::merge::plumbing::tree::TreatAsUnresolved;
    let (parent, index, work) = layers(ctx, backup.oid)?;
    let repo = crate::replay::sandbox(&ctx.repo).map_err(|e| Refusal::failed(e.to_string()))?;
    let tree = |id: ObjectId| -> Result<ObjectId> { Ok(repo.find_commit(id)?.tree_id()?.detach()) };
    let mut current = tree(backup.item.new)?;
    for (from, to) in [(tree(parent)?, index), (index, work)] {
        let options = repo.tree_merge_options()?;
        let mut outcome = repo.merge_trees(from, current, to, Default::default(), options)?;
        if outcome.has_unresolved_conflicts(TreatAsUnresolved::git()) {
            return Ok(false);
        }
        current = outcome.tree.write()?.detach();
    }
    Ok(true)
}

/// Pin every snapshot first. On an error leave all refs reachable, including
/// those for earlier worktrees that were already cleaned.
pub(super) fn around<'a, T>(
    ctx: &Ctx,
    planned: &gix::Repository,
    enabled: bool,
    items: impl IntoIterator<Item = Move<'a>>,
    report: &mut Report,
    publish: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if !enabled {
        return publish();
    }
    let moves = items.into_iter().collect::<Vec<_>>();
    crate::journal::pause_point("autostash-before-recheck");
    let mut backups = Vec::new();
    for &item in &moves {
        if item.old == item.new {
            continue;
        }
        // Rebase keeps the planned commit in memory until publication.
        item.preview(planned)?;
        let paths = tracked(item.ws)?;
        if paths.is_empty() {
            continue;
        }
        let oid = capture(item.ws)?;
        if layers(ctx, oid)?.0 != item.old {
            return Err(Refusal::failed("worktree moved during autostash"));
        }
        let name = format!(
            "refs/stw/autostash/{}/{}",
            item.id,
            crate::journal::new_id("stash")
        );
        backups.push(Backup {
            item,
            name,
            oid,
            paths,
        });
    }
    if backups.is_empty() {
        // Even a loose-files-only worktree may change after the locked check.
        crate::journal::pause_point("autostash-before-publish");
        for item in &moves {
            item.preview(planned)?;
        }
        return publish();
    }
    let refs = backups
        .iter()
        .map(|one| (one.name.clone(), None, Some(one.oid)))
        .collect::<Vec<_>>();
    ctx.update_refs(&refs)?;
    let retain = |mut error: Refusal| {
        for backup in &backups {
            error.message.push_str(&format!(
                "; local work from {} kept at {}",
                backup.item.ws.display(),
                backup.name
            ));
        }
        error
    };
    crate::journal::kill_point("autostash-before-clean");
    for backup in &backups {
        backup.park(ctx).map_err(&retain)?;
    }
    crate::journal::kill_point("autostash-before-publish");
    crate::journal::pause_point("autostash-before-publish");
    for item in &moves {
        if let Err(mut blocked) = item.preview(planned) {
            for backup in &backups {
                if tracked(backup.item.ws)?.is_empty() && backup.restore().is_ok() {
                    ctx.update_refs(&[(backup.name.clone(), Some(backup.oid), None)])?;
                } else {
                    blocked
                        .message
                        .push_str(&format!("; work kept at {}", backup.name));
                }
            }
            return Err(blocked);
        }
    }
    let result = publish().map_err(&retain)?;
    crate::journal::kill_point("autostash-after-publish");
    let mut rows = Vec::new();
    for backup in &backups {
        let id = backup.item.id;
        let ws = backup.item.ws;
        let name = &backup.name;
        if applicable(ctx, backup).map_err(&retain)?
            && tracked(ws).map_err(&retain)?.is_empty()
            && backup.restore().is_ok()
        {
            ctx.update_refs(&[(name.clone(), Some(backup.oid), None)])
                .map_err(&retain)?;
            rows.push(json!({"id":id,"restored":true}));
        } else {
            report.text.push_str(&format!("{id}: local edits kept at {name}. Recover on its first parent in a clean worktree.\n"));
            report.next(
                format!("git stash apply --index {name}"),
                "recover both layers in a clean checkout of the original head",
            );
            rows.push(json!({"id":id,"restored":false,"kept":name}));
        }
    }
    report.field("autostash", json!(rows));
    Ok(result)
}

#[test]
fn autostash_cli_has_priority_over_both_config_values() {
    use super::args::{ChangeArgs, ChangeCommand};
    use clap::Parser;

    #[derive(Parser)]
    struct Parsed {
        #[command(flatten)]
        change: ChangeArgs,
    }
    for command in ["rebase", "restack"] {
        for configured in [None, Some(false), Some(true)] {
            for (flags, expected) in [
                (vec!["--autostash"], true),
                (vec!["--no-autostash"], false),
                (vec!["--autostash", "--no-autostash"], false),
                (vec!["--no-autostash", "--autostash"], true),
                (vec![], configured == Some(true)),
            ] {
                let cli =
                    Parsed::try_parse_from(["change", command, "abcd"].into_iter().chain(flags))
                        .unwrap();
                let Some(
                    ChangeCommand::Rebase { local, .. } | ChangeCommand::Restack { local, .. },
                ) = cli.change.command
                else {
                    panic!("expected a replay command")
                };
                assert_eq!(
                    local.choose(configured),
                    expected,
                    "{command}: {configured:?}"
                );
            }
        }
    }
}
