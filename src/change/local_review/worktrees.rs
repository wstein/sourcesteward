//! What `stw status` reports about worktrees: the changed files of each open Change and the worktrees of a
//! repository with the rule that decides which of them are shown.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use crate::change::store::{Ctx, Worktree, CLOSED, LIVE};
use crate::git_runner::{self, Op, WorktreeOp};

/// Paths listed per Change; `count` always holds the full number.
const MAX_DIRTY_ITEMS: usize = 50;
/// A worktree without a Change and without changed files is shown from this age on.
pub(crate) const STALE_DAYS: u64 = 7;
/// Worktrees of open Changes whose `git status` runs at once; each one mostly waits for the disk.
const PARALLEL: usize = 4;
/// The status of a repository may spend this long on worktrees (the shared deadline of status still applies).
const BUDGET: Duration = Duration::from_secs(3);

fn dirty_unknown(state: &str) -> Value {
    let reason = if state == "partial" {
        "time-budget"
    } else {
        "git-failed"
    };
    json!({"state":state,"reason":reason,"count":null,"items":[],"truncated":false})
}

/// The paths with changes in `dir`, from `git status --porcelain -z --untracked-files=all` (the same call the
/// close checks use). `state` is `ok`, `partial` (the time ran out: git was not asked, or was stopped) or `unknown`
/// (git failed). The call gets what is left of the budget; a command that needs a clean tree asks git without it.
pub(super) fn dirty_files(dir: &Path, deadline: Instant) -> Value {
    read_files(dir, deadline, |bytes| {
        let path = gix::path::from_bstr(std::borrow::Cow::Borrowed(bytes.as_ref())).ok()?;
        serde_json::to_value(stw_model::FilePath::new(dir, &dir.join(path))).ok()
    })
}

fn read_files(dir: &Path, deadline: Instant, file: impl Fn(&[u8]) -> Option<Value>) -> Value {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return dirty_unknown("partial");
    }
    // the shared runner: git stays in the group that Ctrl-C reaches, and its version is read once
    let op = Op::Worktree(WorktreeOp::StatusAll);
    let out = match git_runner::shared().run_within(dir, op, remaining) {
        Ok(out) => out,
        Err(git_runner::GitError::Timeout { .. }) => return dirty_unknown("partial"),
        Err(_) => return dirty_unknown("unknown"),
    };
    let mut entries = out.stdout.split(|b| *b == 0).filter(|e| !e.is_empty());
    let mut items = Vec::new();
    let mut count = 0usize;
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        let (x, y) = (entry[0], entry[1]);
        let renamed = matches!(x, b'R' | b'C') || matches!(y, b'R' | b'C');
        if renamed {
            entries.next(); // the old name follows as its own record
        }
        let status = if x == b'?' {
            "untracked"
        } else if renamed {
            "renamed"
        } else if x == b'A' {
            "added"
        } else if x == b'D' || y == b'D' {
            "deleted"
        } else {
            "modified"
        };
        count += 1;
        if items.len() < MAX_DIRTY_ITEMS {
            let Some(mut item) = file(&entry[3..]) else {
                return dirty_unknown("unknown");
            };
            item["status"] = json!(status);
            items.push(item);
        }
    }
    json!({"state":"ok","count":count,"items":items,"truncated":count > items.len()})
}

/// The usable worktree of an open Change.
pub(super) fn dir_of(ctx: &Ctx, change: &crate::change::store::Change) -> Option<PathBuf> {
    match ctx.worktree_state(change) {
        Worktree::Ok { path, .. } => Some(path),
        _ => None,
    }
}

/// `dirty_files` of each directory, at most `PARALLEL` read at once, in the order of `dirs`; null for none.
pub(in crate::change) fn dirty_files_in(dirs: &[Option<PathBuf>], deadline: Instant) -> Vec<Value> {
    crate::repo::par_map(dirs, PARALLEL, |dir| {
        dir.as_deref()
            .map_or(Value::Null, |dir| dirty_files(dir, deadline))
    })
}

/// The attention reason `dirty`: some open Change has changed files in its worktree.
pub(crate) fn has_dirty_change(open_changes: &Value) -> bool {
    open_changes["items"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["dirty_files"]["count"].as_u64().is_some_and(|n| n > 0))
    })
}

/// Rows of an open Change with changed files: the next step.
pub(super) fn dirty_action(dirty: &Value) -> Value {
    if dirty["count"].as_u64().is_some_and(|n| n > 0) {
        json!("commit-or-discard")
    } else {
        Value::Null
    }
}

/// Whole days since the worktree was last used, from the newer of the modification times of its
/// `logs/HEAD` (appended on every commit, checkout and rebase there) and `HEAD`; the folder itself when the
/// administrative directory has neither. Reading never changes these files, unlike the index.
fn last_used(git_dir: &Path, dir: &Path) -> Option<SystemTime> {
    let newest = ["logs/HEAD", "HEAD"]
        .iter()
        .filter_map(|f| std::fs::metadata(git_dir.join(f)).ok()?.modified().ok())
        .max()
        .or_else(|| std::fs::metadata(dir).ok()?.modified().ok())?;
    Some(newest)
}

fn age_days(git_dir: &Path, dir: &Path) -> Option<u64> {
    let newest = last_used(git_dir, dir)?;
    let secs = SystemTime::now()
        .duration_since(newest)
        .unwrap_or_default()
        .as_secs();
    Some(secs / 86_400)
}

fn in_trash(dir: &Path) -> bool {
    crate::status::in_trash(dir)
}

struct Row {
    dir: PathBuf,
    git_dir: PathBuf,
    branch: Option<String>,
    missing: bool,
    main: bool,
}

/// An exact target commit that the stored landing proof names as containing all of the work.
/// For a multi-head landing, every part must name the same target.
fn landing_target(proof: &Value) -> Option<gix::ObjectId> {
    let against = |part: &Value| {
        matches!(
            part["kind"].as_str(),
            Some("ancestor" | "patch-id" | "tree")
        )
        .then(|| part["against"].as_str())
        .flatten()
        .and_then(|sha| gix::ObjectId::from_hex(sha.as_bytes()).ok())
    };
    match proof["kind"].as_str()? {
        "ancestor" | "patch-id" | "tree" => against(proof),
        "reconcile" => gix::ObjectId::from_hex(proof["target_tip"].as_str()?.as_bytes()).ok(),
        "each" => {
            let parts = proof["proofs"].as_array()?;
            let target = against(parts.first()?)?;
            parts
                .iter()
                .all(|part| against(part) == Some(target))
                .then_some(target)
        }
        _ => None,
    }
}

/// The Change of a commit for status display: the one whose record lists it, else its canonical trailer. This is
/// not a content or authorization proof.
fn display_change_id(
    ctx: &Ctx,
    listed: &BTreeMap<gix::ObjectId, String>,
    oid: gix::ObjectId,
) -> Option<Option<String>> {
    if let Some(id) = listed.get(&oid) {
        return Some(Some(id.clone()));
    }
    let commit = ctx.repo.find_commit(oid).ok()?;
    let message = commit.message_raw().ok()?;
    let ids = super::super::lookup::trailer_ids(message);
    Some(match ids.as_slice() {
        [id] if super::super::trailer::has_single_canonical_line(message, id) => Some(id.clone()),
        _ => None,
    })
}

/// Heads of landed Changes still missing from main, plus the ancestry of main. The saved head
/// and the commit named by its landing proof are alternatives for the same Change: reaching
/// either on main discharges the whole Change, even if an old branch still has the saved head.
struct LandedWork {
    heads: BTreeSet<gix::ObjectId>,
    ids: BTreeSet<String>,
    /// The commits that the records of landed Changes list, with the Change; the line of their message does not count.
    listed: BTreeMap<gix::ObjectId, String>,
    main_history: HashSet<gix::ObjectId>,
}

impl LandedWork {
    /// Walk main once for all Changes. Stop early if all landed work is accounted for. A plain
    /// breadth-first walk does not assume chronological commit dates. An unreadable history or
    /// exhausted deadline cannot establish that a head is absent from main.
    fn read(
        ctx: &Ctx,
        closed: &BTreeSet<String>,
        main: gix::ObjectId,
        deadline: Instant,
    ) -> Option<Self> {
        let mut candidates = BTreeMap::<gix::ObjectId, Vec<usize>>::new();
        let mut pending = BTreeSet::new();
        let mut ids = BTreeMap::new();
        let mut listed = BTreeMap::new();
        let mut remaining = BTreeMap::<usize, BTreeSet<gix::ObjectId>>::new();
        for (index, id) in closed.iter().enumerate() {
            if Instant::now() >= deadline {
                return None;
            }
            let Ok(change) = ctx.load_for_status(id) else {
                continue;
            };
            if !change.closed || change.status() != "landed" {
                continue;
            }
            pending.insert(index);
            ids.insert(id.clone(), index);
            candidates.entry(change.head).or_default().push(index);
            if let Some(target) = change
                .facts("closed")
                .last()
                .and_then(|fact| landing_target(&fact["proof"]))
            {
                if target != change.head {
                    candidates.entry(target).or_default().push(index);
                }
            }
            // The previous landing can already be on main when a reopened
            // Change lands again. Only the latest list describes this landing.
            if let Some(record) = change.facts("commits").last() {
                let commits = record["v"]
                    .as_array()?
                    .iter()
                    .map(|value| gix::ObjectId::from_hex(value.as_str()?.as_bytes()).ok())
                    .collect::<Option<BTreeSet<_>>>()?;
                if !commits.is_empty() {
                    remaining.insert(index, commits);
                }
            }
            for (commit, _) in super::super::membership::landed_facts(&change) {
                listed.insert(commit, id.clone());
            }
        }
        let mut main_history = HashSet::new();
        let mut main_order = Vec::new();
        let shallow = crate::repo::shallow_boundary(&ctx.repo).ok()?;
        let mut incomplete = false;
        if !pending.is_empty() {
            for info in ctx.repo.rev_walk([main]).all().ok()? {
                if Instant::now() >= deadline {
                    return None;
                }
                let id = info.ok()?.id;
                main_history.insert(id);
                main_order.push(id);
                incomplete |= shallow.contains(&id);
                if let Some(changes) = candidates.get(&id) {
                    for change in changes {
                        pending.remove(change);
                    }
                }
                if pending.is_empty() {
                    return Some(Self {
                        heads: BTreeSet::new(),
                        ids: BTreeSet::new(),
                        listed: BTreeMap::new(),
                        main_history: HashSet::new(),
                    });
                }
            }
        }
        // Only look at trailers when exact landing heads did not account for all Changes.
        // Reuse the ancestry just read rather than starting a history walk for each record.
        if !pending.is_empty() {
            for oid in main_order {
                if Instant::now() >= deadline {
                    return None;
                }
                if let Some(name) = display_change_id(ctx, &listed, oid)? {
                    if let Some(index) = ids.get(&name) {
                        if let Some(commits) = remaining.get_mut(index) {
                            if !commits.remove(&oid) && !listed.contains_key(&oid) {
                                // A trailer alone cannot identify which patch was
                                // cherry-picked, especially across two landings.
                                if let Some(key) =
                                    crate::patch_id::commit_patch_key(&ctx.repo, oid).ok()?
                                {
                                    for &candidate in commits.iter() {
                                        if Instant::now() >= deadline {
                                            return None;
                                        }
                                        if crate::patch_id::commit_patch_key(&ctx.repo, candidate)
                                            .ok()?
                                            == Some(key)
                                        {
                                            commits.remove(&candidate);
                                            break;
                                        }
                                    }
                                }
                            }
                            if commits.is_empty() {
                                pending.remove(index);
                            }
                        } else {
                            pending.remove(index);
                        }
                    }
                }
                if pending.is_empty() {
                    return Some(Self {
                        heads: BTreeSet::new(),
                        ids: BTreeSet::new(),
                        listed: BTreeMap::new(),
                        main_history: HashSet::new(),
                    });
                }
            }
        }
        if incomplete {
            return None;
        }
        let ids = ids
            .into_iter()
            .filter_map(|(id, index)| pending.contains(&index).then_some(id))
            .collect();
        let heads = candidates
            .into_iter()
            .filter_map(|(id, changes)| {
                changes
                    .iter()
                    .any(|change| pending.contains(change))
                    .then_some(id)
            })
            .collect();
        Some(Self {
            heads,
            ids,
            listed,
            main_history,
        })
    }

    /// One walk over this branch's commits outside the main ancestry, not one walk per Change.
    fn on_branch(&self, ctx: &Ctx, tip: gix::ObjectId, deadline: Instant) -> bool {
        if (self.heads.is_empty() && self.ids.is_empty()) || Instant::now() >= deadline {
            return false;
        }
        let Ok(walk) = ctx.repo.rev_walk([tip]).selected(|id| {
            Instant::now() < deadline && !self.main_history.contains(&id.to_owned())
        }) else {
            return false;
        };
        for info in walk {
            if Instant::now() >= deadline {
                return false;
            }
            let Ok(info) = info else { return false };
            if self.heads.contains(&info.id) {
                return true;
            }
            match display_change_id(ctx, &self.listed, info.id) {
                Some(Some(id)) if self.ids.contains(&id) => return true,
                None => return false,
                _ => {}
            }
        }
        false
    }
}

/// The worktrees of the repository at `path`: path, kind, head, branch, changed files, unsaved commits (of a
/// Change), age and whether the owner's rule shows it. Null when the repository cannot be read.
pub(crate) fn report(path: &Path, open_changes: &Value, shared_deadline: Option<Instant>) -> Value {
    let deadline =
        (Instant::now() + BUDGET).min(shared_deadline.unwrap_or_else(|| Instant::now() + BUDGET));
    let Ok(ctx) = Ctx::open_for_status(path) else {
        return Value::Null;
    };
    let Ok(found) = crate::repo::worktrees::scan(&ctx.repo) else {
        return Value::Null;
    };
    let mut rows: Vec<Row> = Vec::new();
    if let Some(dir) = &found.main_dir {
        rows.push(Row {
            dir: dir.clone(),
            git_dir: ctx.repo.common_dir().to_path_buf(),
            branch: None,
            missing: false,
            main: true,
        });
    }
    for l in found.linked.iter().chain(&found.relative) {
        rows.push(Row {
            dir: l.dir.clone(),
            git_dir: l.git_dir.clone(),
            branch: l.branch.clone(),
            missing: !l.dir.is_dir(),
            main: false,
        });
    }
    for st in &found.stale {
        // a checkout that git cannot read (no access) is registered as linked and as stale: list it once
        if rows.iter().any(|r| r.dir == st.path) {
            continue;
        }
        rows.push(Row {
            dir: st.path.clone(),
            git_dir: st.git_dir.clone(),
            branch: st.branch.clone(),
            missing: true,
            main: false,
        });
    }
    let show = crate::repo::worktrees::show;
    let live: Vec<String> = ctx
        .ids(LIVE)
        .map(|s| s.into_iter().collect())
        .unwrap_or_default();
    let closed = ctx.ids(CLOSED).unwrap_or_default();
    let mut owner_of: BTreeMap<String, String> = BTreeMap::new();
    for id in &live {
        if let Ok(change) = ctx.load_for_status(id) {
            if let Some(dir) = ctx.worktree_of(&change) {
                owner_of.insert(show(&dir), id.clone());
            }
        }
    }
    let main = super::super::land::target(&ctx, None)
        .ok()
        .and_then(|target| ctx.reference(&target.refname).ok().flatten());
    let mut landed_work = None;
    let mut out: Vec<(String, Value)> = Vec::new();
    for row in rows {
        let shown_path = show(&row.dir);
        let (head, branch) = match ctx.head_of(&row.git_dir) {
            Ok((head, branch)) => (
                head,
                branch.and_then(|b| b.strip_prefix("refs/heads/").map(str::to_string)),
            ),
            Err(_) => (None, row.branch.clone()),
        };
        let branch = branch.or(row.branch.clone());
        let age = age_days(&row.git_dir, &row.dir);
        let last = last_used(&row.git_dir, &row.dir)
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .and_then(|duration| stw_model::Time::from_seconds(duration.as_secs() as i64).ok());
        let registration = found
            .linked
            .iter()
            .chain(&found.relative)
            .find(|r| r.dir == row.dir);
        let stale = found.stale.iter().find(|r| r.path == row.dir);
        let locked = registration
            .filter(|r| r.locked)
            .map(|r| r.lock_reason.clone().unwrap_or_default())
            .or_else(|| {
                stale
                    .filter(|r| r.locked)
                    .map(|r| r.lock_reason.clone().unwrap_or_default())
            });
        let relative = stw_model::FilePath::new(
            &ctx.main,
            &row.dir.canonicalize().unwrap_or_else(|_| row.dir.clone()),
        );
        let dir_name = row.dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
        let mut change_id: Option<String> = None;
        let kind = if row.main {
            "main-checkout"
        } else if in_trash(&row.dir) {
            "trash"
        } else if row.missing {
            "missing"
        } else if let Some(id) = owner_of.get(&shown_path) {
            change_id = Some(id.clone());
            "change"
        } else if closed.contains(dir_name) {
            change_id = Some(dir_name.to_string());
            if ctx.load_for_status(dir_name).is_ok_and(|change| {
                change.status() == "landed" && matches!(ctx.worktree_state(&change), Worktree::Ok { path, .. } if path == row.dir)
            }) {
                "landed"
            } else {
                "closed-change"
            }
        } else if branch.as_deref().is_some_and(|b| {
            ctx.reference(&format!("refs/heads/{b}"))
                .ok()
                .flatten()
                .is_some_and(|tip| {
                    main.is_some_and(|main| {
                        tip != main
                            && landed_work
                                .get_or_insert_with(|| {
                                    LandedWork::read(&ctx, &closed, main, deadline)
                                })
                                .as_ref()
                                .is_some_and(|work| work.on_branch(&ctx, tip, deadline))
                    })
                })
        }) {
            "integration"
        } else {
            "unknown"
        };
        let item = change_id
            .as_deref()
            .filter(|_| kind == "change")
            .and_then(|id| {
                open_changes["items"]
                    .as_array()?
                    .iter()
                    .find(|r| r["id"] == id)
            });
        let dirty_count: Option<u64> = match kind {
            "change" => item.and_then(|r| r["dirty_files"]["count"].as_u64()),
            "integration" | "unknown" => dirty_files(&row.dir, deadline)["count"].as_u64(),
            _ => None,
        };
        let unsaved = item.map(|r| r["workflow"]["unsaved_head"].is_string());
        let shown = match kind {
            "trash" | "closed-change" | "landed" | "missing" => true,
            "integration" | "unknown" => {
                dirty_count.is_none_or(|n| n > 0) || age.is_some_and(|d| d >= STALE_DAYS)
            }
            _ => false,
        };
        out.push((
            shown_path.clone(),
            json!({"path": shown_path, "kind": kind, "change_id": change_id,
                   "relative":relative,"last_used":last,"locked":locked,"prunable":stale.is_some_and(|r|!r.locked),
                   "head": head.map(|h| h.to_string()), "branch": branch,
                   "dirty_count": dirty_count, "unsaved": unsaved,
                   "age_days": age, "shown": shown}),
        ));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Value::Array(out.into_iter().map(|(_, v)| v).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_status_read_after_the_deadline_is_partial_never_zero() {
        let dirty = dirty_files(Path::new("/nonexistent-stw-test"), Instant::now());
        assert_eq!(dirty["state"], "partial");
        assert!(dirty["count"].is_null());
        assert_eq!(dirty["items"], json!([]));
    }
}
