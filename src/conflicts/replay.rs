//! A replay that does not stop at a conflict. Every commit gets a new one; a path in conflict holds a view with marker
//! blocks when its sides are text, else the version of the new parent, and keeps its sides as a formula of the original
//! blobs. A later commit that changes such a path is added to the formula: the view is never merged again. Nothing
//! is written outside the object memory of the handle (`crate::replay::sandbox`).
use std::collections::{BTreeMap, BTreeSet};

use gix::actor::Signature;
use gix::bstr::{BString, ByteSlice};
use gix::object::tree::EntryKind;
use gix::ObjectId;

use super::record::{
    encode_path, Kind, LabeledSide, Origin, OriginKind, PathRecord, Record, Side, State,
};
use super::text::{Document, Side as Text};
use super::Merge;
use crate::replay::{chain, replay_commit_impl, write_commit, ConflictStage, ReplayError, Status};

/// A path that is in conflict in one new commit.
#[derive(Debug, Clone)]
pub(crate) struct Open {
    pub path: BString,
    pub kind: Kind,
    pub terms: Merge<LabeledSide>,
    /// The file holds marker blocks of all sides. Else it is the version of the new parent, and the version of the
    /// replayed commit is in no file.
    pub view: bool,
}

/// The records of the commits of `kept` that hold an open conflict. `old_head` was replayed onto `onto` at `at`.
pub(crate) fn records(
    kept: &[Kept],
    change: &str,
    op: &str,
    onto: ObjectId,
    old_head: ObjectId,
    at: u64,
) -> Vec<Record> {
    kept.iter()
        .filter(|one| !one.open.is_empty())
        .filter_map(|one| {
            Some(Record {
                schema: 1,
                change: change.to_string(),
                commit: one.new?,
                source: one.old,
                parent: one.parent,
                origin: Origin {
                    op: op.to_string(),
                    onto,
                    old_head,
                    kind: OriginKind::Rebase,
                    at,
                },
                paths: one
                    .open
                    .iter()
                    .map(|open| PathRecord {
                        path: encode_path(&open.path),
                        kind: open.kind,
                        terms: open.terms.clone(),
                        blocks: None,
                    })
                    .collect(),
                state: State::Open,
                resolved_by: None,
                resolved_at: None,
                truncated: false,
                total_paths: one.open.len(),
            })
        })
        .collect()
}

/// What became of one commit.
#[derive(Debug, Clone)]
pub(crate) struct Kept {
    pub old: ObjectId,
    /// `None`: the replay changed nothing and the commit was dropped.
    pub new: Option<ObjectId>,
    /// The parent of `new`.
    pub parent: ObjectId,
    pub open: Vec<Open>,
}

fn git_err(e: impl std::fmt::Display) -> ReplayError {
    ReplayError::Git(e.to_string())
}

fn tree_of(repo: &gix::Repository, commit: ObjectId) -> Result<ObjectId, ReplayError> {
    Ok(repo
        .find_commit(commit)
        .map_err(git_err)?
        .tree_id()
        .map_err(git_err)?
        .detach())
}

fn entry(repo: &gix::Repository, tree: ObjectId, path: &[u8]) -> Result<Option<Side>, ReplayError> {
    let tree = repo.find_tree(tree).map_err(git_err)?;
    let found = tree
        .lookup_entry(path.split(|b| *b == b'/'))
        .map_err(git_err)?;
    Ok(found
        .filter(|entry| !entry.mode().is_tree())
        .map(|entry| Side {
            oid: entry.object_id(),
            mode: u32::from(entry.mode().value()),
        }))
}

fn put(
    editor: &mut gix::object::tree::Editor<'_>,
    path: &[u8],
    side: Option<Side>,
) -> Result<(), ReplayError> {
    let path = path.as_bstr();
    match side {
        None => {
            editor.remove(path).map_err(git_err)?;
        }
        Some(side) => {
            let kind = match side.mode {
                0o100755 => EntryKind::BlobExecutable,
                0o120000 => EntryKind::Link,
                0o160000 => EntryKind::Commit,
                0o040000 => EntryKind::Tree,
                _ => EntryKind::Blob,
            };
            editor.upsert(path, kind, side.oid).map_err(git_err)?;
        }
    }
    Ok(())
}

/// The bytes of a side that a view can show: a regular file that Git takes as text, or nothing.
fn text_of(repo: &gix::Repository, side: Option<Side>) -> Result<Option<Vec<u8>>, ReplayError> {
    let Some(side) = side else {
        return Ok(Some(Vec::new()));
    };
    if !matches!(side.mode, 0o100644 | 0o100755) {
        return Ok(None);
    }
    let blob = repo.find_blob(side.oid).map_err(git_err)?;
    Ok((!crate::patch_id::is_binary(&blob.data)).then(|| blob.data.clone()))
}

/// The merged file of a formula; `None` when it has no text to show.
fn view(
    repo: &gix::Repository,
    terms: &Merge<LabeledSide>,
) -> Result<Option<Document>, ReplayError> {
    let mut sides = Vec::new();
    for term in terms.terms() {
        let Some(text) = text_of(repo, term.side)? else {
            return Ok(None);
        };
        sides.push(Text {
            label: term.label.clone(),
            text,
        });
    }
    let sides = Merge::new(sides).map_err(git_err)?;
    Ok(Some(Document::merge(&sides)))
}

fn kind_of(name: &str) -> Kind {
    match name {
        "content" => Kind::Text,
        "add/add" => Kind::AddAdd,
        "modify/delete" => Kind::ModifyDelete,
        "submodule" => Kind::SubmoduleConflict,
        "mode" => Kind::Mode,
        "file/directory" => Kind::FileDirectory,
        "rename/rename" | "rename/delete" | "directory-rename" => Kind::Rename,
        _ => Kind::Unknown,
    }
}

fn short(commit: ObjectId) -> String {
    commit.to_hex_with_len(12).to_string()
}

fn subject(repo: &gix::Repository, commit: ObjectId) -> Result<String, ReplayError> {
    let commit = repo.find_commit(commit).map_err(git_err)?;
    let message = commit.message().map_err(git_err)?;
    Ok(message.summary().to_str_lossy().chars().take(60).collect())
}

/// The mode that the merged file of a formula gets: the one a step changed it to, else the one of the new parent.
fn mode_of(terms: &[LabeledSide]) -> u32 {
    let modes: Vec<Option<u32>> = terms.iter().map(|t| t.side.map(|s| s.mode)).collect();
    let mut mode = modes.first().copied().flatten();
    for pair in modes[1..].chunks_exact(2) {
        if let [Some(before), Some(after)] = pair {
            if before != after {
                mode = Some(*after);
            }
        }
    }
    mode.or_else(|| modes.iter().copied().flatten().next())
        .unwrap_or(0o100644)
}

/// The formula without what cancels, by the sides alone: a label says where a side comes from, not what it is.
fn reduced(terms: &Merge<LabeledSide>) -> Result<Merge<LabeledSide>, ReplayError> {
    let sides = terms.map(|term| term.side);
    let (_, kept) = sides.clone().simplify_with_mapping();
    let kept = match sides.resolve_trivial().terms() {
        [_] => kept[..1].to_vec(),
        _ => kept,
    };
    let terms = kept.iter().map(|i| terms.terms()[*i].clone()).collect();
    Merge::new(terms).map_err(git_err)
}

/// What a formula with text sides comes to: a settled file, or a view that leaves it open.
fn settle(
    repo: &gix::Repository,
    terms: &Merge<LabeledSide>,
) -> Result<Option<(Side, bool)>, ReplayError> {
    let Some(document) = view(repo, terms)? else {
        return Ok(None);
    };
    let oid = repo
        .write_blob(document.render())
        .map_err(git_err)?
        .detach();
    let open = document.blocks().next().is_some();
    let side = Side {
        oid,
        mode: mode_of(terms.terms()),
    };
    Ok(Some((side, open)))
}

/// Replays `old_base..tip` onto `onto`, oldest first, past every conflict. Returns what became of each commit and the
/// new tip.
pub(crate) fn replay_keeping(
    mem: &gix::Repository,
    onto: ObjectId,
    old_base: ObjectId,
    tip: ObjectId,
    committer: &Signature,
) -> Result<(Vec<Kept>, ObjectId), ReplayError> {
    let mut carried: BTreeMap<BString, Open> = BTreeMap::new();
    let mut kept = Vec::new();
    let mut new_tip = onto;
    for commit in chain(mem, old_base, tip)? {
        let one = one(mem, commit, new_tip, &mut carried, committer)?;
        if let Some(new) = one.new {
            new_tip = new;
        }
        kept.push(one);
    }
    Ok((kept, new_tip))
}

fn one(
    repo: &gix::Repository,
    commit: ObjectId,
    parent: ObjectId,
    carried: &mut BTreeMap<BString, Open>,
    committer: &Signature,
) -> Result<Kept, ReplayError> {
    let original = repo.find_commit(commit).map_err(git_err)?;
    let old_parent = original
        .parent_ids()
        .next()
        .map(|id| id.detach())
        .ok_or(ReplayError::RootCommit(commit))?;
    let (base_tree, own_tree, parent_tree) = (
        tree_of(repo, old_parent)?,
        tree_of(repo, commit)?,
        tree_of(repo, parent)?,
    );
    // The merge sees a path that is already in conflict as the old parent had it: the commit's version comes through,
    // and the formula is extended below.
    let onto = if carried.is_empty() {
        parent
    } else {
        let mut editor = repo.edit_tree(parent_tree).map_err(git_err)?;
        for path in carried.keys() {
            put(&mut editor, path, entry(repo, base_tree, path)?)?;
        }
        let masked = editor.write().map_err(git_err)?.detach();
        let mut object: gix::objs::Commit = original
            .decode()
            .map_err(git_err)?
            .into_owned()
            .map_err(git_err)?;
        object.tree = masked;
        object.parents = [parent].into_iter().collect();
        repo.write_object(&object).map_err(git_err)?.detach()
    };
    let onto_tree = tree_of(repo, onto)?;
    let step = replay_commit_impl(repo, commit, onto, committer, true)?;
    let merged = match (step.conflicted_tree, step.new) {
        (Some(tree), _) => tree,
        (None, Some(new)) => tree_of(repo, new)?,
        (None, None) => onto_tree,
    };
    let mut editor = repo.edit_tree(merged).map_err(git_err)?;
    let mut fresh = Vec::new();
    if step.status == Status::Conflicted {
        let stages: BTreeMap<&BString, &[Option<ConflictStage>; 3]> = step
            .conflict_stages
            .iter()
            .map(|(path, stages)| (path, stages))
            .collect();
        let labels = [
            format!("new base {}", short(parent)),
            format!("parent of {}", short(commit)),
            format!("{} {}", short(commit), subject(repo, commit)?),
        ];
        let paths: BTreeSet<&BString> = step.conflicts.iter().map(|c| &c.path).collect();
        for path in paths {
            if carried.contains_key(path) {
                continue;
            }
            let named = step.conflicts.iter().find(|c| &c.path == path);
            let mut kind = kind_of(named.map_or("unknown", |c| c.kind));
            // the sides as the merge saw them, which follows a rename; else what the trees hold at the path
            let [base, ours, theirs] = match stages.get(path) {
                Some(stages) => (*stages).map(|stage| {
                    stage.map(|stage| Side {
                        oid: stage.id,
                        mode: stage.mode,
                    })
                }),
                None => [
                    entry(repo, base_tree, path)?,
                    entry(repo, onto_tree, path)?,
                    entry(repo, own_tree, path)?,
                ],
            };
            if base.is_none() && ours.is_none() && theirs.is_none() {
                continue;
            }
            let terms: Vec<LabeledSide> = [ours, base, theirs]
                .into_iter()
                .zip(&labels)
                .map(|(side, label)| LabeledSide {
                    side,
                    label: label.clone(),
                })
                .collect();
            let terms = Merge::new(terms).map_err(git_err)?;
            let textual =
                matches!(kind, Kind::Text | Kind::AddAdd) && ours.is_some() && theirs.is_some();
            let shown = if textual { settle(repo, &terms)? } else { None };
            let (side, view) = match shown {
                // a view without a block would hide what the merge called a conflict
                Some((side, true)) => (Some(side), true),
                _ => {
                    if textual {
                        let binary =
                            text_of(repo, ours)?.is_none() || text_of(repo, theirs)?.is_none();
                        kind = if binary { Kind::Binary } else { Kind::Unknown };
                    }
                    (entry(repo, parent_tree, path)?, false)
                }
            };
            put(&mut editor, path, side)?;
            if kind == Kind::FileDirectory {
                // the names that the merge made up beside the path
                let made = format!("{path}~");
                for extra in added(repo, parent_tree, merged)? {
                    if extra.starts_with(made.as_bytes()) {
                        put(&mut editor, &extra, None)?;
                    }
                }
            }
            if named.is_some_and(|c| c.kind == "directory-rename") {
                // the merge moved the file along with the folder: it is in no file until that is decided
                let own_names = added(repo, base_tree, own_tree)?;
                for extra in added(repo, parent_tree, merged)? {
                    let moved = !own_names.contains(&extra)
                        && entry(repo, merged, &extra)?.map(|s| s.oid) == theirs.map(|s| s.oid);
                    if moved {
                        put(&mut editor, &extra, None)?;
                    }
                }
            }
            fresh.push(Open {
                path: path.clone(),
                kind,
                terms,
                view,
            });
        }
    }
    // the paths that were in conflict before this commit
    let mut settled = Vec::new();
    for (path, open) in carried.iter_mut() {
        let (before, after) = (entry(repo, base_tree, path)?, entry(repo, own_tree, path)?);
        if before == after {
            put(&mut editor, path, entry(repo, parent_tree, path)?)?;
            continue;
        }
        let mut terms = open.terms.clone().into_terms();
        terms.push(LabeledSide {
            side: before,
            label: format!("parent of {}", short(commit)),
        });
        terms.push(LabeledSide {
            side: after,
            label: format!("{} {}", short(commit), subject(repo, commit)?),
        });
        let mut terms = Merge::new(terms).map_err(git_err)?;
        let textual = open.view && before.is_some() && after.is_some();
        let shown = if textual {
            terms = reduced(&terms)?;
            settle(repo, &terms)?
        } else {
            None
        };
        match shown {
            Some((side, still)) => {
                put(&mut editor, path, Some(side))?;
                if !still {
                    settled.push(path.clone());
                }
            }
            None => {
                // no view can hold it: the file is the version of the new base again
                let base_side = terms.terms()[0].side;
                put(&mut editor, path, base_side)?;
                open.view = false;
                if open.kind == Kind::Text {
                    open.kind = if before.is_none() || after.is_none() {
                        Kind::ModifyDelete
                    } else {
                        Kind::Binary
                    };
                }
            }
        }
        open.terms = terms;
    }
    for path in settled {
        carried.remove(&path);
    }
    carried.extend(fresh.into_iter().map(|open| (open.path.clone(), open)));
    let tree = editor.write().map_err(git_err)?.detach();
    let open: Vec<Open> = carried.values().cloned().collect();
    let empty = tree == parent_tree && open.is_empty() && step.status != Status::EmptyStart;
    let new = if empty {
        None
    } else {
        Some(write_commit(
            repo, &original, tree, parent, old_parent, own_tree, committer,
        )?)
    };
    Ok(Kept {
        old: commit,
        new,
        parent,
        open,
    })
}

/// The files that `tree` has and `base` does not.
fn added(
    repo: &gix::Repository,
    base: ObjectId,
    tree: ObjectId,
) -> Result<Vec<BString>, ReplayError> {
    use gix::diff::tree_with_rewrites::Change;
    let base = repo.find_tree(base).map_err(git_err)?;
    let tree = repo.find_tree(tree).map_err(git_err)?;
    let changes = repo
        .diff_tree_to_tree(
            &base,
            &tree,
            gix::diff::Options::default().with_rewrites(None),
        )
        .map_err(git_err)?;
    Ok(changes
        .into_iter()
        .filter_map(|change| match change {
            Change::Addition {
                location,
                entry_mode,
                ..
            } if !entry_mode.is_tree() => Some(location),
            _ => None,
        })
        .collect())
}

#[cfg(test)]
mod tests;
