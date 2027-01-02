//! Keep a private Git stash per dirty worktree until both layers have returned.
use super::{land, store::Ctx, Refusal, Report, Result};
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use gix::ObjectId;
use serde_json::json;
use std::path::Path;

#[derive(clap::Args, Clone, Copy, Default)]
pub(crate) struct Options {
    /// Carry tracked edits and the index across the move (default: rebase.autoStash)
    #[arg(long, overrides_with = "no_autostash")]
    autostash: bool,
    /// Require clean worktrees even when rebase.autoStash is set
    #[arg(long, overrides_with = "autostash")]
    no_autostash: bool,
}

impl Options {
    pub(super) fn enabled(self, ctx: &Ctx) -> bool {
        self.for_repo(&ctx.repo)
    }

    pub(crate) fn for_repo(self, repo: &gix::Repository) -> bool {
        self.choose(repo.config_snapshot().boolean("rebase.autoStash"))
    }

    fn choose(self, configured: Option<bool>) -> bool {
        self.autostash || (!self.no_autostash && configured == Some(true))
    }
}

/// Keep the normal save guards and the save record when a replay carries
/// edits as well as commits. Other commands still require clean worktrees.
pub(super) fn save_for_move(
    ctx: &Ctx,
    id: &str,
    enabled: bool,
) -> Result<Option<(serde_json::Value, String)>> {
    if enabled {
        super::save::require_savable(ctx, id)?;
        if let Some((_, None)) = super::save::left_unsaved(ctx, id) {
            let done = super::save::save(ctx, Some(id), None, None, false)?;
            let mut fields = serde_json::Value::Object(done.fields);
            fields["line"] = json!(done.text.trim_end());
            return Ok(Some((fields, done.text)));
        }
    }
    super::save::autosave_for_review(ctx, id)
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
    output(ws, git_runner::shared().run(ws, Op::Worktree(op)))
}

fn output(
    ws: &Path,
    result: std::result::Result<git_runner::Output, git_runner::GitError>,
) -> Result<Vec<u8>> {
    result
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
                        if matches!(self.id, "undo" | "sync") {
                            "git status --short".into()
                        } else {
                            format!("stw change show {}", self.id)
                        },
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

fn unsupported(why: &str) -> Refusal {
    Refusal::new("autostash-unsupported", why, "git status --short")
}

fn validate_paths(ctx: &Ctx, item: &Move<'_>, paths: &[String]) -> Result<()> {
    let index = git(item.ws, WorktreeOp::IndexEntries)?;
    let links = index
        .split(|b| *b == 0)
        .filter(|line| line.starts_with(b"160000 "))
        .filter_map(|line| line.splitn(2, |b| *b == b'\t').nth(1))
        .collect::<std::collections::BTreeSet<_>>();
    let original = ctx.repo.find_commit(item.old)?.tree()?;
    for path in paths {
        let bytes = path.as_bytes();
        if links.contains(bytes)
            || super::proof::entry(ctx, item.old, bytes)?.is_some_and(|(mode, _)| mode == 0o160000)
        {
            return Err(unsupported("save submodule changes before autostash"));
        }
        let components = bytes.split(|b| *b == b'/').collect::<Vec<_>>();
        for end in 1..=components.len() {
            if let Some(entry) = original.lookup_entry(components[..end].iter().copied())? {
                if entry.mode().is_tree() == (end == components.len()) {
                    return Err(unsupported(
                        "save file/directory replacements before autostash",
                    ));
                }
            }
        }
    }
    Ok(())
}

impl Move<'_> {
    fn run_git(
        &self,
        op: WorktreeOp,
    ) -> std::result::Result<git_runner::Output, git_runner::GitError> {
        if self.id == "sync" {
            git_runner::shared().run_sync_pin(self.ws, op)
        } else {
            git_runner::shared().run(self.ws, Op::Worktree(op))
        }
    }

    fn git(&self, op: WorktreeOp) -> Result<Vec<u8>> {
        output(self.ws, self.run_git(op))
    }

    pub(super) fn needs_clean_checkout(&self, ctx: &Ctx) -> Result<bool> {
        Ok(!self.tracked(ctx)?.is_empty())
    }

    fn tracked(&self, ctx: &Ctx) -> Result<Vec<String>> {
        tracked_paths(self.git(WorktreeOp::StatusAll)?, |row| {
            // Sync ignores edits inside a submodule and a moved checkout.
            // A staged change to the gitlink itself still needs validation.
            Ok(self.id == "sync"
                && row.starts_with(b" M ")
                && super::proof::entry(ctx, self.old, &row[3..])?
                    .is_some_and(|(mode, _)| mode == 0o160000))
        })
    }
}

fn tracked(ws: &Path) -> Result<Vec<String>> {
    tracked_paths(git(ws, WorktreeOp::StatusAll)?, |_| Ok(false))
}

fn tracked_paths(status: Vec<u8>, ignore: impl Fn(&[u8]) -> Result<bool>) -> Result<Vec<String>> {
    let mut names = Vec::new();
    let mut parts = status.split(|b| *b == 0);
    while let Some(row) = parts.next().filter(|row| !row.is_empty()) {
        if row.starts_with(b"?? ") || ignore(row)? {
            continue;
        }
        if row[1] == b'D' && matches!(row[0], b'A' | b'R' | b'C') {
            return Err(unsupported("a newly staged file is missing on disk"));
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

fn capture(item: &Move<'_>) -> Result<ObjectId> {
    capture_tracked(item, &mut false)
}

fn capture_tracked(item: &Move<'_>, wrote_objects: &mut bool) -> Result<ObjectId> {
    let result = item.run_git(WorktreeOp::CreateStash);
    let uncertain = match &result {
        Err(
            git_runner::GitError::NotFound
            | git_runner::GitError::Version { .. }
            | git_runner::GitError::Repo(_)
            | git_runner::GitError::Refused { .. }
            | git_runner::GitError::Argument(_)
            | git_runner::GitError::Transport { .. },
        ) => false,
        Err(git_runner::GitError::IncompleteOutput { command, .. }) if command == "--version" => {
            false
        }
        Err(_) => true,
        Ok(_) => false,
    };
    let output = output(item.ws, result).map_err(|mut error| {
        error.object_writes_unknown = uncertain;
        error
    })?;
    *wrote_objects = true;
    String::from_utf8_lossy(&output)
        .trim()
        .parse()
        .map_err(|_| {
            Refusal::failed(format!(
                "could not capture tracked edits in {}",
                item.ws.display()
            ))
        })
}

fn recovery(owner: &str, name: &str) -> String {
    let actual = name
        .strip_prefix(super::recover::PREFIX)
        .and_then(|tail| tail.split_once('/'))
        .map_or(owner, |(id, _)| id);
    format!("stw change recover {actual} {name}")
}

impl Backup<'_> {
    fn restore(&self) -> Result<()> {
        let oid =
            Hex40::parse(&self.oid.to_string()).ok_or_else(|| Refusal::failed("expected SHA-1"))?;
        self.item.git(WorktreeOp::ApplyStash { oid })?;
        Ok(())
    }

    // Reapply only on the original or the planned head, never over newer edits.
    // No failure here may prevent the next independent recovery.
    fn rollback(&self, ctx: &Ctx) -> Result<()> {
        let repo = crate::repo::open(self.item.ws)?;
        let actual = repo.head_id()?.detach();
        if actual != self.item.old && actual != self.item.new {
            return Err(Refusal::failed("worktree moved outside replay"));
        }
        let clean = self.item.tracked(ctx)?.is_empty();
        if !clean && actual != self.item.old {
            return Err(Refusal::failed("worktree changed after publication"));
        }
        if clean {
            if actual != self.item.old && !applicable(ctx, self)? {
                return Err(Refusal::failed("edits conflict with the new head"));
            }
            self.restore()?;
        }
        if actual == self.item.old && layers(ctx, capture(&self.item)?)? != layers(ctx, self.oid)? {
            return Err(Refusal::failed("worktree changed"));
        }
        ctx.update_refs(&[(self.name.clone(), Some(self.oid), None)])
    }

    fn park(&self, ctx: &Ctx) -> Result<()> {
        if layers(ctx, capture(&self.item)?)? != layers(ctx, self.oid)? {
            return Err(Refusal::failed("local work changed during autostash"));
        }
        self.item.git(WorktreeOp::RestorePaths {
            paths: self.paths.clone(),
        })?;
        if !self.item.tracked(ctx)?.is_empty() {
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
    Ok(conflicts(ctx, backup.oid, backup.item.new)?.is_empty())
}

pub(super) fn conflicts(ctx: &Ctx, oid: ObjectId, head: ObjectId) -> Result<Vec<String>> {
    Ok(merge_plan(ctx, oid, head)?.0)
}

/// Preview both layers and record only the paths that would actually change.
fn merge_plan(
    ctx: &Ctx,
    oid: ObjectId,
    head: ObjectId,
) -> Result<(Vec<String>, std::collections::BTreeSet<Vec<u8>>)> {
    use gix::diff::tree_with_rewrites::Change;
    use gix::merge::plumbing::tree::TreatAsUnresolved;
    let (parent, index, work) = layers(ctx, oid)?;
    let repo = crate::replay::sandbox(&ctx.repo).map_err(|e| Refusal::failed(e.to_string()))?;
    let tree = |id: ObjectId| -> Result<ObjectId> { Ok(repo.find_commit(id)?.tree_id()?.detach()) };
    let mut current = tree(head)?;
    let mut changed = std::collections::BTreeSet::new();
    for (from, to) in [(tree(parent)?, index), (index, work)] {
        let options = repo.tree_merge_options()?;
        let mut outcome = repo.merge_trees(from, current, to, Default::default(), options)?;
        if outcome.has_unresolved_conflicts(TreatAsUnresolved::git()) {
            let mut paths = std::collections::BTreeSet::new();
            for conflict in outcome
                .conflicts
                .iter()
                .filter(|c| c.is_unresolved(TreatAsUnresolved::git()))
            {
                let (ours, theirs) = conflict.changes_in_resolution();
                for path in [ours.location(), theirs.location()] {
                    paths.insert(path.to_string());
                }
            }
            if paths.is_empty() {
                return Err(Refusal::failed("unresolved merge without file names"));
            }
            return Ok((paths.into_iter().collect(), changed));
        }
        let next = outcome.tree.write()?.detach();
        let before = repo.find_tree(current)?;
        let after = repo.find_tree(next)?;
        for change in repo.diff_tree_to_tree(
            &before,
            &after,
            gix::diff::Options::default().with_rewrites(None),
        )? {
            let (location, mode) = match change {
                Change::Addition {
                    location,
                    entry_mode,
                    ..
                }
                | Change::Deletion {
                    location,
                    entry_mode,
                    ..
                }
                | Change::Modification {
                    location,
                    entry_mode,
                    ..
                }
                | Change::Rewrite {
                    location,
                    entry_mode,
                    ..
                } => (location, entry_mode),
            };
            if !mode.is_tree() {
                changed.insert(location.to_vec());
            }
        }
        current = next;
    }
    Ok((Vec::new(), changed))
}

/// Loose files matter only where restoring a saved layer would write or remove a path.
pub(super) fn restore_conflicts(
    ctx: &Ctx,
    item: Move<'_>,
    oid: ObjectId,
) -> Result<(Vec<String>, Vec<String>)> {
    let (conflicts, changed) = merge_plan(ctx, oid, item.old)?;
    if !conflicts.is_empty() {
        return Ok((conflicts, Vec::new()));
    }
    let mut loose_conflicts = Vec::new();
    let checkout = crate::repo::open(item.ws)?;
    let ignore_case = checkout.config_snapshot().boolean("core.ignorecase") == Some(true);
    for ignored in [false, true] {
        let loose = item.git(WorktreeOp::Untracked { ignored })?;
        for path in loose.split(|b| *b == 0).filter(|path| !path.is_empty()) {
            if changed
                .iter()
                .any(|target| paths_overlap(path, target, ignore_case))
            {
                loose_conflicts.push(String::from_utf8_lossy(path).into_owned());
            }
        }
    }
    loose_conflicts.sort();
    loose_conflicts.dedup();
    Ok((conflicts, loose_conflicts))
}

fn paths_overlap(a: &[u8], b: &[u8], ignore_case: bool) -> bool {
    let mut a = a
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty());
    let mut b = b
        .split(|byte| *byte == b'/')
        .filter(|part| !part.is_empty());
    loop {
        match (a.next(), b.next()) {
            (Some(left), Some(right))
                if if ignore_case {
                    left.eq_ignore_ascii_case(right)
                } else {
                    left == right
                } => {}
            (Some(_), Some(_)) => return false,
            _ => return true,
        }
    }
}

pub(super) fn restore_pin(ctx: &Ctx, item: Move<'_>, name: &str) -> Result<()> {
    let Move {
        ws,
        old: head,
        new: oid,
        ..
    } = item;
    let (merge_conflicts, loose_conflicts) = restore_conflicts(ctx, item, oid)?;
    let conflicts = [merge_conflicts, loose_conflicts].concat();
    if !conflicts.is_empty() {
        return Err(Refusal::new(
            "untracked-in-the-way",
            format!("files in the way: {}", conflicts.join(", ")),
            "stw edits list",
        ));
    }
    let checkout = crate::repo::open(ws)?;
    if checkout.common_dir().canonicalize()? != ctx.common
        || checkout.workdir().and_then(|dir| dir.canonicalize().ok()) != Some(ws.canonicalize()?)
        || checkout.head_id()?.detach() != head
        || ctx.reference(name)? != Some(oid)
        || !item.tracked(ctx)?.is_empty()
    {
        return Err(Refusal::new(
            "worktree-changed",
            "the worktree or edit ref moved",
            "stw edits list",
        ));
    }
    let oid = Hex40::parse(&oid.to_string()).ok_or_else(|| Refusal::failed("expected SHA-1"))?;
    item.git(WorktreeOp::ApplyStash { oid })
        .map_err(|mut refusal| {
            refusal.writes = vec!["index", "worktree"];
            refusal.next = format!(
                "git -C {} status --short",
                crate::oplog::undo_plan::shell_word(&ws.to_string_lossy())
            );
            refusal.message.push_str(&format!(
                "; inspect the worktree before retrying; kept {name}"
            ));
            refusal
        })?;
    Ok(())
}

pub(crate) struct UndoPin {
    pub id: String,
    pub name: String,
    pub command: String,
}

pub(crate) const RECOVER: &str =
    "recover staged and unstaged edits in a new worktree at the original head";

/// The pins precede the undo journal. Link them to the operation being undone
/// so a retry can find them even after a kill before the first journal write.
pub(crate) fn undo_pins(
    top: &Path,
    target: &str,
) -> std::result::Result<Vec<UndoPin>, super::stand::Failure> {
    let ctx = Ctx::open(top).map_err(super::stand::failure)?;
    let prefix = "refs/stw/autostash/";
    let mut pins = Vec::new();
    for (name, _) in ctx.refs_below(prefix).map_err(super::stand::failure)? {
        let Some((id, suffix)) = name.strip_prefix(prefix).and_then(|s| s.split_once('/')) else {
            continue;
        };
        let Some(stash) = suffix
            .strip_prefix(target)
            .and_then(|s| s.strip_prefix('-'))
        else {
            continue;
        };
        // Recovery commands include the ref name in shell input.
        if (id == "undo"
            || id.starts_with("undo-") && super::edits::standalone(id)
            || super::id::is_canonical(id))
            && crate::journal::valid_id(target)
            && stash.starts_with("stash-")
            && crate::journal::valid_id(stash)
        {
            pins.push(UndoPin {
                id: id.into(),
                command: recovery(id, &name),
                name,
            });
        }
    }
    Ok(pins)
}

/// Undo plans own the worktree paths and IDs until publication has finished.
pub(crate) struct UndoMove {
    pub id: String,
    pub ws: std::path::PathBuf,
    pub old: ObjectId,
    pub new: ObjectId,
}

impl UndoMove {
    fn item(&self) -> Move<'_> {
        Move {
            id: &self.id,
            ws: &self.ws,
            old: self.old,
            new: self.new,
        }
    }

    pub(crate) fn preview(&self, repo: &gix::Repository) -> Result<()> {
        self.item().preview(repo)?;
        let paths = tracked(&self.ws)?;
        if !paths.is_empty() {
            let ctx = Ctx::open(&self.ws)?;
            validate_paths(&ctx, &self.item(), &paths)?;
        }
        Ok(())
    }
}

/// Use the same pinning, rollback and recovery commands for undo as for replay.
pub(crate) fn around_undo<T>(
    top: &Path,
    moves: &[UndoMove],
    target: &str,
    publish: impl FnOnce() -> Result<T>,
) -> Result<(T, Report)> {
    let ctx = Ctx::open(top)?;
    let mut report = Report::new("done");
    let done = park_and_publish(
        &ctx,
        &ctx.repo,
        Some(target),
        moves.iter().map(UndoMove::item),
        &mut report,
        publish,
    )?;
    Ok((done, report))
}

/// Pin all edits before cleaning any worktree. On failure, restore each
/// independently and keep the pins whose recovery did not finish.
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
    park_and_publish(ctx, planned, None, items, report, publish)
}

fn snapshot<'a>(
    ctx: &Ctx,
    item: Move<'a>,
    undo_of: Option<&str>,
    wrote_objects: &mut bool,
) -> Result<Option<Backup<'a>>> {
    let paths = item.tracked(ctx)?;
    if paths.is_empty() {
        return Ok(None);
    }
    validate_paths(ctx, &item, &paths)?;
    let oid = capture_tracked(&item, wrote_objects)?;
    if layers(ctx, oid)?.0 != item.old {
        return Err(Refusal::failed("worktree moved during autostash"));
    }
    let stash = crate::journal::new_id("stash");
    let suffix = match undo_of {
        Some(target) => format!("{target}-{stash}"),
        None => stash,
    };
    let owner = super::edits::pin_owner(ctx, item.id, item.ws)?;
    let name = format!("refs/stw/autostash/{owner}/{suffix}");
    Ok(Some(Backup {
        item,
        name,
        oid,
        paths,
    }))
}

/// Git computes the destination commit during sync. Keep the pin across
/// the subprocess and check the actual destination before replaying edits.
pub(crate) struct SyncPin<'a> {
    // An edits operation must not drop this ref while Git computes the new tip.
    _guard: super::store::Lock,
    ctx: Ctx,
    backup: Backup<'a>,
}

impl SyncPin<'_> {
    pub(crate) fn hint(&self) -> String {
        let origin = if super::edits::unverified_pin(&self.backup.name) {
            " The original linked worktree cannot be verified; recover in a separate worktree."
        } else {
            ""
        };
        format!(
            "local edits kept at {}.{origin} Run {}",
            self.backup.name,
            super::edits::restore_hint(&self.ctx.top, &self.backup.name, false)
        )
    }

    /// For edits that conflict with the new head, where `edits restore` refuses.
    pub(crate) fn conflict_hint(&self) -> String {
        format!(
            "local edits conflict with the new head and are kept. Run {}",
            super::edits::recover_hint(&self.ctx.top, &self.backup.name)
        )
    }

    pub(crate) fn resume(mut self, branch: &str, head: ObjectId) -> bool {
        // Sync still catches signals here. ApplyStash runs in its own process group.
        if !crate::status::head_facts(&self.ctx.repo)
            .is_ok_and(|f| f.branch.as_deref() == Some(branch) && f.head == Some(head))
            || crate::status::operation(&self.ctx.repo).is_some()
        {
            return false;
        }
        self.backup.item.new = head;
        if self.backup.item.preview(&self.ctx.repo).is_err() {
            return false;
        }
        self.backup.rollback(&self.ctx).is_ok()
    }
}

pub(crate) fn park_sync(
    ws: &Path,
    old: ObjectId,
    tip: ObjectId,
) -> std::result::Result<Option<SyncPin<'_>>, String> {
    let save = || -> Result<Option<SyncPin<'_>>> {
        let ctx = Ctx::open(ws)?;
        let guard = ctx.lock("sync")?;
        let item = Move {
            id: "sync",
            ws,
            old,
            new: tip,
        };
        let Some(backup) = snapshot(&ctx, item, None, &mut false)? else {
            return Ok(None);
        };
        item.preview(&ctx.repo)?;
        let _hold = crate::signals::hold();
        ctx.update_refs(&[(backup.name.clone(), None, Some(backup.oid))])?;
        let pin = SyncPin {
            ctx,
            backup,
            _guard: guard,
        };
        crate::journal::kill_point("autostash-before-clean");
        if let Err(mut err) = pin.backup.park(&pin.ctx) {
            if pin.backup.rollback(&pin.ctx).is_err() {
                err.message.push_str(&format!("; {}", pin.hint()));
            }
            return Err(err);
        }
        crate::journal::kill_point("autostash-before-publish");
        Ok(Some(pin))
    };
    save().map_err(|e| e.message)
}

fn capture_failure(mut error: Refusal, wrote_objects: bool) -> Refusal {
    if wrote_objects {
        error = error.after_start_if(true);
        error.object_writes_unknown = true;
    }
    error
}

fn park_and_publish<'a, T>(
    ctx: &Ctx,
    planned: &gix::Repository,
    undo_of: Option<&str>,
    items: impl IntoIterator<Item = Move<'a>>,
    report: &mut Report,
    publish: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let moves = items.into_iter().collect::<Vec<_>>();
    crate::journal::pause_point("autostash-before-recheck");
    let mut backups = Vec::new();
    let mut wrote_objects = false;
    let track_objects = undo_of.is_some();
    for &item in &moves {
        if item.old == item.new {
            continue;
        }
        // Rebase keeps the planned commit in memory until publication.
        item.preview(planned)
            .map_err(|error| capture_failure(error, track_objects && wrote_objects))?;
        if let Some(backup) = snapshot(ctx, item, undo_of, &mut wrote_objects)
            .map_err(|error| capture_failure(error, track_objects && wrote_objects))?
        {
            backups.push(backup);
        }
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
    let _hold = crate::signals::hold();
    ctx.update_refs(&refs)
        .map_err(|error| capture_failure(error, track_objects && wrote_objects))?;
    let result = (|| {
        crate::journal::kill_point("autostash-before-clean");
        crate::journal::pause_point("autostash-before-clean");
        for backup in &backups {
            backup.park(ctx)?;
        }
        crate::journal::kill_point("autostash-before-publish");
        crate::journal::pause_point("autostash-before-publish");
        for item in &moves {
            item.preview(planned)?;
        }
        publish()
    })()
    .map_err(|error| {
        let mut error = capture_failure(error, track_objects && wrote_objects);
        error.failed = true;
        if !error.writes.contains(&"local-ref") {
            error.writes.push("local-ref");
        }
        for backup in &backups {
            if let Err(failure) = backup.rollback(ctx) {
                error.object_writes_unknown |= failure.object_writes_unknown;
                error.message.push_str(&format!(
                    "; {}: {} kept at {}",
                    backup.item.ws.display(),
                    failure.message,
                    backup.name
                ));
                // Keep the undo ID and report every pin if several checkouts failed.
                if error.next.starts_with("stw undo ") {
                    error
                        .message
                        .push_str(&format!("; after undo (`{}`)", error.next));
                }
                error.message.push_str(&format!(
                    "; recover with `{}`",
                    recovery(backup.item.id, &backup.name)
                ));
            }
        }
        error
    })?;
    crate::journal::kill_point("autostash-after-publish");
    let mut rows = Vec::new();
    for backup in &backups {
        let id = backup.item.id;
        let ws = backup.item.ws;
        let name = &backup.name;
        if applicable(ctx, backup).unwrap_or(false)
            && tracked(ws).is_ok_and(|edits| edits.is_empty())
            && backup.restore().is_ok()
            && ctx
                .update_refs(&[(name.clone(), Some(backup.oid), None)])
                .is_ok()
        {
            rows.push(json!({"id":id,"restored":true}));
        } else {
            report
                .text
                .push_str(&format!("{id}: local edits kept at {name}.\n"));
            report.next(recovery(backup.item.id, &backup.name), RECOVER);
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
