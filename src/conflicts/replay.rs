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
    decode_path, encode_path, Kind, LabeledSide, Origin, OriginKind, PathRecord, Record, Side,
    State,
};
use super::text::{Document, Side as Text};
use super::Merge;
use crate::replay::{chain, replay_commit_impl, write_commit, ReplayError, Status};

/// A path that is in conflict in one new commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    pub path: BString,
    pub kind: Kind,
    pub terms: Merge<LabeledSide>,
    /// The file holds marker blocks of all sides.
    pub view: bool,
    /// The name of the file in the replayed commit; `None` when that commit does not have it.
    pub own: Option<BString>,
    /// Without a view: the version of the replayed commit stands unchanged in the new tree, at `own`. Else it is in no
    /// file.
    pub in_tree: bool,
}

/// In the label of a side of a record: the name that the file has on that side, when it is not the path of the record.
/// An older `stw` keeps a label as it is, so it reads such a record.
const NAMED: char = '\u{1f}';
/// In the label of the own side: where the new base would have the file, when its folder was renamed there.
const SUGGESTED: char = '\u{1e}';

fn label(text: &str, name: Option<&BString>, path: &BString) -> String {
    match name {
        Some(name) if name != path => format!("{text}{NAMED}{}", encode_path(name)),
        _ => text.to_string(),
    }
}

fn marked(text: &str, mark: char) -> Option<Vec<u8>> {
    let rest = text.split_once(mark)?.1;
    decode_path(rest.split([NAMED, SUGGESTED]).next().unwrap_or_default())
}

/// The other names that the sides of a record have the file under.
pub fn former_names(terms: &Merge<LabeledSide>) -> Vec<BString> {
    let found: BTreeSet<BString> = terms
        .terms()
        .iter()
        .filter_map(|term| marked(&term.label, NAMED))
        .map(BString::from)
        .collect();
    found.into_iter().collect()
}

/// The place in a renamed folder that the new base would give the file of a record.
pub fn suggested_name(terms: &Merge<LabeledSide>) -> Option<BString> {
    terms
        .terms()
        .iter()
        .find_map(|term| marked(&term.label, SUGGESTED))
        .map(BString::from)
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
pub struct Kept {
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
pub(crate) fn view(
    repo: &gix::Repository,
    terms: &Merge<LabeledSide>,
) -> Result<Option<Document>, ReplayError> {
    let mut sides = Vec::new();
    for term in terms.terms() {
        let Some(text) = text_of(repo, term.side)? else {
            return Ok(None);
        };
        sides.push(Text {
            label: term
                .label
                .split([NAMED, SUGGESTED])
                .next()
                .unwrap_or_default()
                .to_string(),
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
pub fn replay_keeping(
    mem: &gix::Repository,
    onto: ObjectId,
    old_base: ObjectId,
    tip: ObjectId,
    committer: &Signature,
) -> Result<(Vec<Kept>, ObjectId), ReplayError> {
    replay_inputs(mem, onto, &chain(mem, old_base, tip)?, committer)
}

/// The original commits of a restack can span several saved ranges. Their
/// order is known, but a later range started on a view, not on the old tip.
pub(crate) fn replay_inputs(
    mem: &gix::Repository,
    onto: ObjectId,
    inputs: &[ObjectId],
    committer: &Signature,
) -> Result<(Vec<Kept>, ObjectId), ReplayError> {
    let mut carried: BTreeMap<BString, Open> = BTreeMap::new();
    let mut kept = Vec::new();
    let mut new_tip = onto;
    for &commit in inputs {
        let one = one(mem, commit, new_tip, &mut carried, committer)?;
        if let Some(new) = one.new {
            new_tip = new;
        }
        kept.push(one);
    }
    Ok((kept, new_tip))
}

/// The entry at `path`, a folder too.
fn raw_entry(
    repo: &gix::Repository,
    tree: ObjectId,
    path: &[u8],
) -> Result<Option<Side>, ReplayError> {
    let tree = repo.find_tree(tree).map_err(git_err)?;
    let found = tree
        .lookup_entry(path.split(|b| *b == b'/'))
        .map_err(git_err)?;
    Ok(found.map(|entry| Side {
        oid: entry.object_id(),
        mode: u32::from(entry.mode().value()),
    }))
}

/// Make `path` what `parent` has there. Where `parent` has a file in place of a folder of the path, that file comes back.
fn restore(
    repo: &gix::Repository,
    editor: &mut gix::object::tree::Editor<'_>,
    parent: ObjectId,
    path: &[u8],
) -> Result<(), ReplayError> {
    for (at, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
        if let Some(file) = entry(repo, parent, &path[..at])? {
            return put(editor, &path[..at], Some(file));
        }
    }
    put(editor, path, raw_entry(repo, parent, path)?)
}

/// The files that two trees have differently, without pairing names: an equal folder is not read.
fn changed(
    repo: &gix::Repository,
    from: ObjectId,
    to: ObjectId,
) -> Result<BTreeSet<BString>, ReplayError> {
    use gix::diff::tree_with_rewrites::Change;
    let from = repo.find_tree(from).map_err(git_err)?;
    let to = repo.find_tree(to).map_err(git_err)?;
    let options = gix::diff::Options::default().with_rewrites(None);
    let found = repo
        .diff_tree_to_tree(&from, &to, options)
        .map_err(git_err)?;
    Ok(found
        .into_iter()
        .map(|change| match change {
            Change::Addition { location, .. }
            | Change::Deletion { location, .. }
            | Change::Modification { location, .. }
            | Change::Rewrite { location, .. } => location,
        })
        .collect())
}

/// Whether one path is the other, or lies in it.
fn related(a: &[u8], b: &[u8]) -> bool {
    let inside = |a: &[u8], b: &[u8]| a.starts_with(b) && a.get(b.len()) == Some(&b'/');
    a == b || inside(a, b) || inside(b, a)
}

/// How two trees differ, by file.
struct Difference {
    /// The files that differ, a rename as its two names.
    files: BTreeSet<BString>,
    /// Old name to new name.
    renames: BTreeMap<BString, BString>,
    /// Too many names to pair: no rename of this side is known for sure.
    aborted: bool,
}

/// The rename detection of the trees gives up beyond this many names to pair; then no pair is safe.
const RENAME_LIMIT: usize = 1000;

fn differences(
    repo: &gix::Repository,
    base: ObjectId,
    tree: ObjectId,
) -> Result<Difference, ReplayError> {
    use gix::diff::tree_with_rewrites::Change;
    let base = repo.find_tree(base).map_err(git_err)?;
    let tree = repo.find_tree(tree).map_err(git_err)?;
    let changes = repo
        .diff_tree_to_tree(
            &base,
            &tree,
            gix::diff::Options::default().with_rewrites(Some(gix::diff::Rewrites::default())),
        )
        .map_err(git_err)?;
    let mut found = Difference {
        files: BTreeSet::new(),
        renames: BTreeMap::new(),
        aborted: false,
    };
    let (mut added, mut removed) = (0_usize, 0_usize);
    for change in changes {
        match change {
            Change::Addition {
                location,
                entry_mode,
                ..
            } if !entry_mode.is_tree() => {
                added += 1;
                found.files.insert(location);
            }
            Change::Deletion {
                location,
                entry_mode,
                ..
            } if !entry_mode.is_tree() => {
                removed += 1;
                found.files.insert(location);
            }
            Change::Modification {
                location,
                entry_mode,
                ..
            } if !entry_mode.is_tree() => {
                found.files.insert(location);
            }
            Change::Rewrite {
                source_location,
                location,
                entry_mode,
                ..
            } if !entry_mode.is_tree() => {
                found.files.insert(source_location.clone());
                found.files.insert(location.clone());
                found.renames.insert(source_location, location);
            }
            _ => {}
        }
    }
    found.aborted = added > RENAME_LIMIT && removed > RENAME_LIMIT;
    Ok(found)
}

fn parent_folder(path: &[u8]) -> Option<&[u8]> {
    path.rfind_byte(b'/').map(|at| &path[..at])
}

/// Where the renames of one side put a file that the other side added to a folder of `renames`.
fn moved_folder(renames: &BTreeMap<BString, BString>, path: &BString) -> Option<BString> {
    let folder = parent_folder(path)?;
    let mut targets: BTreeMap<BString, usize> = BTreeMap::new();
    for (from, to) in renames {
        if parent_folder(from) == Some(folder) {
            if let Some(to) = parent_folder(to).filter(|to| *to != folder) {
                *targets.entry(to.into()).or_default() += 1;
            }
        }
    }
    let (target, _) = targets.into_iter().max_by_key(|(_, n)| *n)?;
    let mut moved = target;
    moved.extend_from_slice(&path[folder.len()..]);
    Some(moved)
}

/// What the merge engine gave for a commit: its tree, the paths it reported as conflicts, and the names whose outcome
/// was decided here instead.
struct Engine<'a> {
    tree: ObjectId,
    conflicts: BTreeSet<&'a BString>,
    views: &'a BTreeMap<BString, Option<Side>>,
    handled: &'a BTreeSet<BString>,
}

/// The trees of one commit and what the two sides did to the old parent.
struct Step<'a> {
    repo: &'a gix::Repository,
    base: ObjectId,
    own: ObjectId,
    parent: ObjectId,
    labels: [String; 3],
}

impl Step<'_> {
    fn open(
        &self,
        path: &BString,
        kind: Kind,
        sides: [(Option<BString>, Option<Side>); 3],
        in_tree: bool,
        suggested: Option<&BString>,
    ) -> Result<Open, ReplayError> {
        let [ours, base, theirs] = sides;
        let own = theirs
            .1
            .and(theirs.0.clone().or_else(|| Some(path.clone())));
        let mut terms: Vec<LabeledSide> = [ours, base, theirs]
            .into_iter()
            .zip(&self.labels)
            .map(|((name, side), text)| LabeledSide {
                side,
                label: label(text, name.as_ref(), path),
            })
            .collect();
        if let Some(suggested) = suggested {
            let last = &mut terms[2].label;
            last.push(SUGGESTED);
            last.push_str(&encode_path(suggested));
        }
        Ok(Open {
            path: path.clone(),
            kind,
            terms: Merge::new(terms).map_err(git_err)?,
            view: false,
            own,
            in_tree,
        })
    }

    /// Record files at their actual names. A directory has no blob of its own.
    fn keep_path(&self, path: &BString, kind: Kind) -> Result<Open, ReplayError> {
        let sides = [
            (None, entry(self.repo, self.parent, path)?),
            (None, entry(self.repo, self.base, path)?),
            (None, entry(self.repo, self.own, path)?),
        ];
        self.open(path, kind, sides, false, None)
    }

    /// Revisit only displaced versions. Keep the new base at a blocked
    /// name, with one record per affected path, then let the caller check
    /// every version again, including anything this restoration displaced.
    fn keep_collisions(
        &self,
        tree: ObjectId,
        lost: &BTreeSet<BString>,
        own: &Difference,
        theirs: &Difference,
        before: &BTreeSet<BString>,
        carried: &mut BTreeMap<BString, Open>,
    ) -> Result<ObjectId, ReplayError> {
        let repo = self.repo;
        let mut repair = repo.edit_tree(tree).map_err(git_err)?;
        for path in lost {
            if before.contains(path) {
                continue;
            }
            let directory = a_folder(repo, [self.parent, self.own], path)?;
            let deleted =
                entry(repo, self.own, path)?.is_none() && entry(repo, self.base, path)?.is_some();
            // Replacing a marker at the destination also displaces
            // the other version that the record names at its source.
            let mut affected = BTreeSet::from([path.clone()]);
            for (from, to) in own.renames.iter().chain(&theirs.renames) {
                if from == path || to == path {
                    affected.extend([from.clone(), to.clone()]);
                }
            }
            let renamed = affected.len() > 1;
            if !directory && !deleted && !renamed {
                continue;
            }
            // Changes to children are checked individually by lost().
            for name in affected {
                if before.contains(&name) {
                    continue;
                }
                restore(repo, &mut repair, self.parent, &name)?;
                let kind = if a_folder(repo, [self.parent, self.own], &name)? {
                    Kind::FileDirectory
                } else if renamed {
                    Kind::Rename
                } else {
                    Kind::ModifyDelete
                };
                if entry(repo, self.parent, &name)? != entry(repo, self.own, &name)? {
                    carried.insert(name.clone(), self.keep_path(&name, kind)?);
                }
            }
        }
        Ok(repair.write().map_err(git_err)?.detach())
    }

    /// A marker view is only a rendering. A later checkout of the same
    /// blob still needs its row, even when the path itself did not change.
    fn orphaned_view(
        &self,
        tree: ObjectId,
        path: &BString,
        open: &BTreeMap<BString, Open>,
    ) -> Result<bool, ReplayError> {
        Ok(!open.get(path).is_some_and(|row| row.view)
            && entry(self.repo, tree, path)? == entry(self.repo, self.parent, path)?)
    }

    /// What the step would lose. Every version that the commit or the new parent has changed, created or renamed
    /// is in `tree` as it is, or went into a clean merge at its path (of the engine, or of a formula here), or is a side
    /// of an open conflict that names it; a deletion is not undone; and what a conflict says about the files is so.
    /// The paths that break this.
    fn lost(
        &self,
        tree: ObjectId,
        own: &Difference,
        theirs: &Difference,
        before: &BTreeSet<BString>,
        open: &BTreeMap<BString, Open>,
        engine: &Engine<'_>,
    ) -> Result<BTreeSet<BString>, ReplayError> {
        let repo = self.repo;
        let mut lost = BTreeSet::new();
        for (own_side, side_tree, side, other_tree, other) in [
            (true, self.own, own, self.parent, theirs),
            (false, self.parent, theirs, self.own, own),
        ] {
            let sources: BTreeMap<&BString, &BString> =
                side.renames.iter().map(|(from, to)| (to, from)).collect();
            // a file that the new tree has as the side has it is kept: only the others need a look, which are few
            // also when the new base changed a great many
            let differ = changed(repo, side_tree, tree)?;
            for path in side.files.intersection(&differ) {
                let there = entry(repo, other_tree, path)?;
                let was = entry(repo, self.base, path)?;
                let now = entry(repo, tree, path)?;
                let Some(version) = entry(repo, side_tree, path)? else {
                    // gone on this side: it stays gone, unless the other side has its own say
                    let undone = now.is_some()
                        && was.is_some()
                        && there == was
                        && !side.renames.contains_key(path)
                        && !before.contains(path)
                        && !open.contains_key(path);
                    if undone {
                        lost.insert(path.clone());
                    }
                    continue;
                };
                let source = sources.get(path).copied().unwrap_or(path);
                let renamed = source != path;
                // the new parent holds a stand-in where a conflict was: the record has the sides
                if (!renamed && Some(version) == was) || (!own_side && before.contains(path)) {
                    continue;
                }
                // a conflict of an earlier commit that this one settles: the merge of its formula
                if own_side && before.contains(source) && !open.contains_key(path) && now.is_some()
                {
                    continue;
                }
                let named = open.values().any(|row| {
                    row.terms.terms().iter().any(|term| {
                        let name = marked(&term.label, NAMED).map(BString::from);
                        term.side == Some(version)
                            && (name.as_ref().unwrap_or(&row.path) == path || &row.path == path)
                    })
                });
                if named || now == Some(version) {
                    continue;
                }
                let there_name = other.renames.get(source).unwrap_or(source);
                let other_side = entry(repo, other_tree, there_name)?;
                let source_side = entry(repo, self.base, source)?;
                // the engine had both versions of the file, reported no conflict, and its result stands: as with
                // `git rebase`, whatever it made of them (a `merge=union` attribute, repeated lines)
                let at = if there_name == source {
                    path
                } else {
                    there_name
                };
                let decided = [path, source, at]
                    .into_iter()
                    .any(|name| engine.handled.contains(name) || engine.conflicts.contains(name));
                let found = entry(repo, tree, at)?;
                let mut merged = other_side.is_some()
                    && !decided
                    && !before.contains(source)
                    && found.is_some()
                    && found == entry(repo, engine.tree, at)?;
                for at in [path, there_name] {
                    let found = entry(repo, tree, at)?;
                    merged |= match (other_side, source_side) {
                        // moved along with a rename of the other side, or renamed and changed there
                        (Some(other), Some(base)) if version == base => found == Some(other),
                        (Some(other), Some(base)) if other == base => found == Some(version),
                        (Some(other), Some(base)) => {
                            let terms = [other, base, version].map(|side| LabeledSide {
                                side: Some(side),
                                label: String::new(),
                            });
                            let terms = Merge::new(terms.to_vec()).map_err(git_err)?;
                            matches!(settle(repo, &terms)?, Some((side, false)) if found == Some(side))
                        }
                        _ => found == Some(version),
                    };
                }
                if !merged {
                    lost.insert(path.clone());
                }
            }
        }
        for path in engine.views.keys() {
            if self.orphaned_view(tree, path, open)? {
                lost.insert(path.clone());
            }
        }
        for row in open.values() {
            // a file that is said to hold marker blocks holds the view of this formula, byte for byte
            let holds_view = !row.view
                || matches!(
                    settle(repo, &row.terms)?,
                    Some((view, true)) if entry(repo, tree, &row.path)? == Some(view)
                );
            let name = row.own.as_ref().unwrap_or(&row.path);
            let last = row.terms.terms().last().and_then(|term| term.side);
            if !holds_view || (row.in_tree && entry(repo, tree, name)? != last) {
                lost.insert(row.path.clone());
            }
        }
        Ok(lost)
    }

    /// Merge the sides of one file at `path`: a settled file, a view, or else the version of the new parent. Returns
    /// the record when the file stays in conflict.
    fn merge(
        &self,
        editor: &mut gix::object::tree::Editor<'_>,
        restored: &mut BTreeSet<BString>,
        path: &BString,
        kind: Kind,
        sides: [(Option<BString>, Option<Side>); 3],
    ) -> Result<Option<Open>, ReplayError> {
        let [ours, base, theirs] = [sides[0].1, sides[1].1, sides[2].1];
        if theirs == base || ours == theirs {
            put(editor, path, ours)?;
            return Ok(None);
        }
        if ours == base {
            put(editor, path, theirs)?;
            return Ok(None);
        }
        let mut open = self.open(path, kind, sides, false, None)?;
        let textual =
            matches!(kind, Kind::Text | Kind::AddAdd) && ours.is_some() && theirs.is_some();
        match textual
            .then(|| settle(self.repo, &open.terms))
            .transpose()?
            .flatten()
        {
            Some((side, true)) => {
                put(editor, path, Some(side))?;
                open.view = true;
            }
            // the changes of both sides fit together
            Some((side, false)) => {
                put(editor, path, Some(side))?;
                return Ok(None);
            }
            None => {
                if textual {
                    let binary = text_of(self.repo, ours)?.is_none()
                        || text_of(self.repo, theirs)?.is_none();
                    open.kind = if binary { Kind::Binary } else { Kind::Unknown };
                }
                if ours.is_some() {
                    put(editor, path, ours)?;
                } else {
                    restored.insert(path.clone());
                }
            }
        }
        Ok(Some(open))
    }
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
    // The merge sees a file that is in conflict and in no file as the old parent had it: the commit's version comes
    // through, and the formula is extended below. A file whose own version is in the tree is merged as it is.
    let onto = if carried.values().all(|open| open.in_tree) {
        parent
    } else {
        let mut editor = repo.edit_tree(parent_tree).map_err(git_err)?;
        for (path, open) in carried.iter().filter(|(_, open)| !open.in_tree) {
            // a folder of the new base stays
            if raw_entry(repo, parent_tree, path)?.is_none_or(|side| side.mode != 0o040000) {
                let name = open.own.as_ref().unwrap_or(path);
                put(&mut editor, path, entry(repo, base_tree, name)?)?;
            }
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
    let step = replay_commit_impl(repo, commit, onto, committer, false)?;
    let merged = match (step.conflicted_tree, step.new) {
        (Some(tree), _) => tree,
        (None, Some(new)) => tree_of(repo, new)?,
        (None, None) => onto_tree,
    };
    let conflicted = step.status == Status::Conflicted;
    let mut editor = repo.edit_tree(merged).map_err(git_err)?;
    let mut fresh: BTreeMap<BString, Open> = BTreeMap::new();
    let mut checked = None;
    let files = Step {
        repo,
        base: base_tree,
        own: own_tree,
        parent: parent_tree,
        labels: [
            format!("new base {}", short(parent)),
            format!("parent of {}", short(commit)),
            format!("{} {}", short(commit), subject(repo, commit)?),
        ],
    };
    // the files in conflict before this commit, under their names in the commits
    let views: BTreeMap<_, _> = carried
        .iter()
        .filter(|(_, row)| row.view)
        .map(|(path, row)| (path.clone(), row.terms.terms()[0].side))
        .collect();
    let before: BTreeSet<BString> = carried
        .iter()
        .flat_map(|(path, open)| [Some(path.clone()), open.own.clone()])
        .flatten()
        .collect();
    if conflicted || !carried.is_empty() {
        let own = differences(repo, base_tree, own_tree)?;
        let theirs = differences(repo, base_tree, parent_tree)?;
        for side in [&own, &theirs] {
            if side.aborted {
                let first = side.files.first().map(ToString::to_string);
                return Err(ReplayError::Unsupported(
                    first.unwrap_or_default(),
                    "too many files to tell which were renamed",
                ));
            }
        }
        // the files whose outcome is decided here, by their names in the trees
        let mut handled: BTreeSet<BString> = BTreeSet::new();
        let mut restored: BTreeSet<BString> = BTreeSet::new();
        carry(
            &files,
            &mut editor,
            &mut restored,
            &mut handled,
            &own,
            carried,
        )?;
        if conflicted {
            renamed_files(
                &files,
                &mut editor,
                &mut restored,
                &mut handled,
                &own,
                &theirs,
                &mut fresh,
            )?;
            new_in_renamed_folders(&files, &mut editor, &mut handled, &own, &theirs, &mut fresh)?;
            // the other conflicts, and what the commit changed inside or above one of them
            let paths: BTreeSet<&BString> = step.conflicts.iter().map(|c| &c.path).collect();
            let mut open_now = paths.clone();
            open_now.extend(
                own.files
                    .iter()
                    .filter(|q| paths.iter().any(|path| related(q, path))),
            );
            for path in open_now {
                if handled.contains(path) || carried.contains_key(path) || fresh.contains_key(path)
                {
                    continue;
                }
                let sides = [
                    entry(repo, parent_tree, path)?,
                    entry(repo, base_tree, path)?,
                    entry(repo, own_tree, path)?,
                ];
                let [ours, base, theirs_side] = sides;
                if (base.is_none() && ours.is_none() && theirs_side.is_none())
                    || ours == theirs_side
                {
                    continue;
                }
                let named = step.conflicts.iter().find(|c| &c.path == path);
                let mut kind = named.map_or(Kind::FileDirectory, |c| kind_of(c.kind));
                let textual = matches!(kind, Kind::Text | Kind::AddAdd)
                    && ours.is_some()
                    && theirs_side.is_some();
                let mut open = files.open(
                    path,
                    kind,
                    [(None, ours), (None, base), (None, theirs_side)],
                    false,
                    None,
                )?;
                let shown = if textual {
                    settle(repo, &open.terms)?
                } else {
                    None
                };
                match shown {
                    // a view without a block would hide what the merge called a conflict
                    Some((side, true)) => {
                        put(&mut editor, path, Some(side))?;
                        open.view = true;
                    }
                    _ => {
                        if textual {
                            let binary = text_of(repo, ours)?.is_none()
                                || text_of(repo, theirs_side)?.is_none();
                            kind = if binary { Kind::Binary } else { Kind::Unknown };
                        }
                        open.kind = kind;
                        restored.insert(path.clone());
                    }
                }
                handled.insert(path.clone());
                fresh.insert(path.clone(), open);
            }
        }
        for path in &restored {
            restore(repo, &mut editor, parent_tree, path)?;
        }
        // the names that the merge made up beside a path, as `f~new parent`
        let so_far = editor.write().map_err(git_err)?.detach();
        for extra in added(repo, parent_tree, so_far)? {
            let made_up = step.conflicts.iter().any(|c| {
                let path = &c.path;
                let ends = path
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| **b == b'/')
                    .map(|(at, _)| at)
                    .chain([path.len()]);
                ends.into_iter()
                    .any(|at| extra.starts_with(&path[..at]) && extra.get(at) == Some(&b'~'))
            });
            if made_up && !own.files.contains(&extra) {
                put(&mut editor, &extra, None)?;
            }
        }
        checked = Some((own, theirs, handled));
    }
    carried.extend(fresh);
    let mut tree = editor.write().map_err(git_err)?.detach();
    // without a conflict, here or from before, the tree is the merge itself: what it gives is the measure
    if let Some((own, theirs, handled)) = checked {
        let engine = Engine {
            views: &views,
            tree: merged,
            conflicts: step.conflicts.iter().map(|c| &c.path).collect(),
            handled: &handled,
        };
        let mut lost = files.lost(tree, &own, &theirs, &before, carried, &engine)?;
        if !lost.is_empty() {
            tree = files.keep_collisions(tree, &lost, &own, &theirs, &before, carried)?;
            lost = files.lost(tree, &own, &theirs, &before, carried, &engine)?;
        }
        // The first term is the file of the new base. Restore it only
        // where a directory restoration exposed an earlier marker view.
        if views.keys().any(|path| lost.contains(path)) {
            let mut clean = repo.edit_tree(tree).map_err(git_err)?;
            for (path, side) in &views {
                if lost.contains(path) && files.orphaned_view(tree, path, carried)? {
                    put(&mut clean, path, *side)?;
                }
            }
            tree = clean.write().map_err(git_err)?.detach();
            lost = files.lost(tree, &own, &theirs, &before, carried, &engine)?;
        }
        if !lost.is_empty() {
            let paths: Vec<String> = lost.iter().map(ToString::to_string).collect();
            return Err(ReplayError::Unsupported(
                paths.join(", "),
                "a version would be gone, in no file and named by no conflict",
            ));
        }
        if conflicted
            && carried.is_empty()
            && step.conflicts.iter().all(|c| !handled.contains(&c.path))
        {
            let path = step.conflicts.first().map(|c| c.path.to_string());
            return Err(ReplayError::Unsupported(
                path.unwrap_or_default(),
                "this conflict cannot be kept",
            ));
        }
    }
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

/// The files that were in conflict before this commit: what the commit does to them is added to their formulas, and a
/// file that it renames takes its record along.
fn carry(
    files: &Step<'_>,
    editor: &mut gix::object::tree::Editor<'_>,
    restored: &mut BTreeSet<BString>,
    handled: &mut BTreeSet<BString>,
    own: &Difference,
    carried: &mut BTreeMap<BString, Open>,
) -> Result<(), ReplayError> {
    let repo = files.repo;
    for (mut path, mut open) in std::mem::take(carried) {
        let old_name = open.own.clone().unwrap_or_else(|| path.clone());
        let new_name = own.renames.get(&old_name).unwrap_or(&old_name).clone();
        let before = entry(repo, files.base, &old_name)?;
        let after = entry(repo, files.own, &new_name)?;
        handled.extend([path.clone(), old_name.clone(), new_name.clone()]);
        if before == after && old_name == new_name {
            if !open.in_tree {
                if open.view {
                    put(editor, &path, entry(repo, files.parent, &path)?)?;
                } else {
                    restored.insert(path.clone());
                }
            }
            carried.insert(path, open);
            continue;
        }
        // the record follows a rename of the commit, when the file is where the commit had it
        if new_name != old_name && path == old_name {
            let taken = raw_entry(repo, files.parent, &new_name)?;
            if taken.is_some() && taken != raw_entry(repo, files.base, &new_name)? {
                restored.insert(new_name.clone());
                // The old record may be a marker view. Its first term is the
                // unmarked base; keeping the view would orphan its markers.
                if open.view {
                    put(editor, &old_name, open.terms.terms()[0].side)?;
                } else {
                    restored.insert(old_name.clone());
                }
                open.view = false;
                open.in_tree = false;
                open.kind = Kind::Rename;
            } else {
                put(editor, &old_name, None)?;
            }
            path = new_name.clone();
        }
        let mut terms = open.terms.clone().into_terms();
        if path != open.path {
            // the sides so far had the file under the former path
            for term in &mut terms {
                if marked(&term.label, NAMED).is_none() && term.side.is_some() {
                    term.label = label(&term.label, Some(&open.path), &path);
                }
            }
        }
        for (side, name, text) in [
            (before, &old_name, files.labels[1].clone()),
            (after, &new_name, files.labels[2].clone()),
        ] {
            terms.push(LabeledSide {
                side,
                label: label(&text, Some(name), &path),
            });
        }
        let mut terms = Merge::new(terms).map_err(git_err)?;
        open.own = after.map(|_| new_name.clone());
        if open.in_tree {
            open.in_tree = after.is_some();
        } else {
            let textual = open.view && before.is_some() && after.is_some();
            let shown = if textual {
                terms = reduced(&terms)?;
                settle(repo, &terms)?
            } else {
                None
            };
            match shown {
                Some((side, still)) => {
                    put(editor, &path, Some(side))?;
                    if !still {
                        continue;
                    }
                }
                None => {
                    // no view can hold it: the file is the version of the new base again
                    let base_side = terms.terms()[0].side;
                    if open.view || path != open.path {
                        put(editor, &path, base_side)?;
                    } else {
                        restored.insert(path.clone());
                    }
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
        }
        open.terms = terms;
        open.path = path.clone();
        carried.insert(path, open);
    }
    Ok(())
}

/// The files that a side renamed and that both sides touched. The merge of the engine writes its own content for them,
/// so their outcome is computed here from the files of the three trees.
#[allow(clippy::too_many_arguments)]
fn renamed_files(
    files: &Step<'_>,
    editor: &mut gix::object::tree::Editor<'_>,
    restored: &mut BTreeSet<BString>,
    handled: &mut BTreeSet<BString>,
    own: &Difference,
    theirs: &Difference,
    fresh: &mut BTreeMap<BString, Open>,
) -> Result<(), ReplayError> {
    let repo = files.repo;
    let sources: BTreeSet<&BString> = own.renames.keys().chain(theirs.renames.keys()).collect();
    for from in sources {
        if handled.contains(from) {
            continue;
        }
        let base = entry(repo, files.base, from)?;
        let at = |tree, renames: &BTreeMap<BString, BString>| -> Result<_, ReplayError> {
            let name = renames.get(from).unwrap_or(from);
            Ok(entry(repo, tree, name)?.map(|side| (name.clone(), side)))
        };
        let ours = at(files.parent, &theirs.renames)?;
        let mine = at(files.own, &own.renames)?;
        let (o, ours) = ours.map_or((None, None), |(n, s)| (Some(n), Some(s)));
        let (m, mine) = mine.map_or((None, None), |(n, s)| (Some(n), Some(s)));
        // one side did nothing to it: the merge has it right
        let untouched = |name: &Option<BString>, side| name.as_ref() == Some(from) && side == base;
        if untouched(&o, ours) || untouched(&m, mine) {
            continue;
        }
        let both = o.is_some() && m.is_some();
        // a side that made another kind of thing of the file, as a link, has not edited the renamed one
        let retyped = [ours, mine]
            .into_iter()
            .flatten()
            .any(|side| base.is_some_and(|base| base.mode & 0o170000 != side.mode & 0o170000));
        let renamed_twice = o.as_ref() != Some(from) && m.as_ref() != Some(from);
        let two_names = both && o != m && (renamed_twice || retyped);
        let path = match (&o, &m) {
            _ if two_names => m.clone().unwrap_or_default(),
            (Some(o), _) if o != from => o.clone(),
            (_, Some(m)) if m != from => m.clone(),
            _ => from.clone(),
        };
        // another file of the other side has the name already
        let taken = |tree, side_name: &Option<BString>| -> Result<bool, ReplayError> {
            Ok(side_name.as_ref() != Some(&path) && entry(repo, tree, &path)?.is_some())
        };
        let collision = !two_names && (taken(files.parent, &o)? || taken(files.own, &m)?);
        handled.extend(
            [Some(from.clone()), o.clone(), m.clone()]
                .into_iter()
                .flatten(),
        );
        handled.insert(path.clone());
        let sides = [
            (o.clone(), ours),
            (Some(from.clone()), base),
            (m.clone(), mine),
        ];
        // names that the file left
        for name in [Some(from), o.as_ref(), m.as_ref()].into_iter().flatten() {
            if name != &path && !two_names && !a_folder(repo, [files.parent, files.own], name)? {
                put(editor, name, None)?;
            }
        }
        if two_names {
            let mut blocked = false;
            for (name, tree, side) in [(&o, files.own, ours), (&m, files.parent, mine)] {
                if let Some(name) = name {
                    if entry(repo, tree, name)?.is_some_and(|there| Some(there) != side) {
                        blocked = true;
                    }
                }
            }
            if blocked {
                for name in [Some(from), o.as_ref(), m.as_ref()].into_iter().flatten() {
                    restored.insert(name.clone());
                    if entry(repo, files.own, name)? != entry(repo, files.parent, name)? {
                        fresh.insert(name.clone(), files.keep_path(name, Kind::Rename)?);
                    }
                }
                continue;
            }
            // each side keeps its file under its name
            if o.as_ref() != Some(from) && m.as_ref() != Some(from) {
                put(editor, from, None)?;
            }
            if let Some(o) = &o {
                put(editor, o, ours)?;
            }
            put(editor, &path, mine)?;
            fresh.insert(
                path.clone(),
                files.open(&path, Kind::Rename, sides, true, None)?,
            );
        } else if collision {
            let here = [
                entry(repo, files.parent, &path)?,
                entry(repo, files.own, &path)?,
            ];
            let sides = [(None, here[0]), (Some(from.clone()), None), (None, here[1])];
            // the file that moved here was not changed by its other side: two files of one name, shown together
            let plain = (mine == base || m.as_ref() == Some(&path))
                && (ours == base || o.as_ref() == Some(&path));
            let kind = if plain { Kind::AddAdd } else { Kind::Rename };
            if let Some(open) = files.merge(editor, restored, &path, kind, sides)? {
                fresh.insert(path.clone(), open);
            }
            // a change of the other source would be in no file: record it under its own name
            for (name, side) in [(&o, ours), (&m, mine)] {
                if let Some(name) = name.as_ref().filter(|name| **name != path) {
                    if side != base && m.as_ref() != Some(name) {
                        // the new base changed it and the commit moved it away: its file stays
                        put(editor, name, side)?;
                        let sides = [(None, side), (Some(from.clone()), base), (None, None)];
                        fresh.insert(
                            name.clone(),
                            files.open(name, Kind::ModifyDelete, sides, false, None)?,
                        );
                    } else if side != base {
                        let sides = [(None, None), (Some(from.clone()), base), (None, mine)];
                        fresh.insert(
                            name.clone(),
                            files.open(name, Kind::Rename, sides, false, None)?,
                        );
                    }
                }
            }
        } else if !both {
            // renamed on one side, deleted on the other: the deletion of the new base stands
            put(editor, &path, ours)?;
            fresh.insert(
                path.clone(),
                files.open(&path, Kind::Rename, sides, false, None)?,
            );
        } else {
            let regular =
                |side: Option<Side>| side.is_some_and(|s| matches!(s.mode, 0o100644 | 0o100755));
            let kind = if regular(ours) && regular(mine) && regular(base) {
                Kind::Text
            } else if [ours, mine]
                .iter()
                .any(|s| s.is_some_and(|s| s.mode == 0o160000))
            {
                Kind::SubmoduleConflict
            } else {
                Kind::Unknown
            };
            if let Some(open) = files.merge(editor, restored, &path, kind, sides)? {
                fresh.insert(path.clone(), open);
            }
        }
    }
    Ok(())
}

/// Whether a side has a folder at `path`: what stands there is then not the file that left the name.
fn a_folder(
    repo: &gix::Repository,
    trees: [ObjectId; 2],
    path: &[u8],
) -> Result<bool, ReplayError> {
    for tree in trees {
        if raw_entry(repo, tree, path)?.is_some_and(|side| side.mode == 0o040000) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A file that one side added to a folder that the other side renamed.
fn new_in_renamed_folders(
    files: &Step<'_>,
    editor: &mut gix::object::tree::Editor<'_>,
    handled: &mut BTreeSet<BString>,
    own: &Difference,
    theirs: &Difference,
    fresh: &mut BTreeMap<BString, Open>,
) -> Result<(), ReplayError> {
    let repo = files.repo;
    let gone = |tree, path: &BString| -> Result<bool, ReplayError> {
        Ok(match parent_folder(path) {
            Some(folder) => raw_entry(repo, tree, folder)?.is_none(),
            None => false,
        })
    };
    for (side, other, tree, other_tree) in [
        (own, theirs, files.own, files.parent),
        (theirs, own, files.parent, files.own),
    ] {
        let targets: BTreeSet<&BString> = side.renames.values().collect();
        for path in &side.files {
            // only a file of a folder that the other side renamed
            let Some(suggested) = moved_folder(&other.renames, path) else {
                continue;
            };
            let added = entry(repo, tree, path)?;
            if added.is_none()
                || handled.contains(path)
                || targets.contains(path)
                || entry(repo, files.base, path)?.is_some()
                || !gone(other_tree, path)?
            {
                continue;
            }
            let own_side = tree == files.own;
            // what the merge moved along with the folder
            for name in [path, &suggested] {
                if name != path && entry(repo, files.parent, name)?.is_none() {
                    put(editor, name, entry(repo, files.own, name)?)?;
                }
            }
            // it stays at its own path: the record names the other place
            put(editor, path, added)?;
            let sides = if own_side {
                [(None, None), (None, None), (Some(path.clone()), added)]
            } else {
                [(Some(path.clone()), added), (None, None), (None, None)]
            };
            handled.extend([path.clone(), suggested.clone()]);
            fresh.insert(
                path.clone(),
                files.open(path, Kind::Rename, sides, own_side, Some(&suggested))?,
            );
        }
    }
    Ok(())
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
