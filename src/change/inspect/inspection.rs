//! Read stored trees without consulting the index, checkout, or diff drivers.
use crate::error::Result;
use crate::patch_id::{changed_files, content, is_binary, Pair};
use crate::patch_rename::paired_entries;
use gix::diff::blob::{Algorithm, Diff as Changes, InternedInput};
use gix::objs::tree::EntryKind;
use gix::{ObjectId, Repository};
use std::str::from_utf8;
use stw_model::inspection::*;
use stw_model::{ChangeId, CommitId, FilePath, Known, Reason, Repo, Time};

/// Compare two commits. With no starting commit, use the first parent. The limit counts whole
/// hunks across all files. Even at zero, file metadata and counts are complete.
pub fn diff(
    repo: &Repository,
    from: Option<ObjectId>,
    to: ObjectId,
    limit: usize,
) -> Result<Known<Diff>> {
    if from.is_none() {
        return patch(repo, to, limit);
    }
    Ok(Known::Ok {
        value: compare(repo, from, to, limit)?,
    })
}

fn compare(repo: &Repository, from: Option<ObjectId>, to: ObjectId, limit: usize) -> Result<Diff> {
    let old = match from {
        Some(id) => repo.find_commit(id)?.tree()?,
        None => repo.empty_tree(),
    };
    let new = repo.find_commit(to)?.tree()?;
    let mut result = Diff {
        from: from.map(|id| CommitId(id.to_string())),
        to: CommitId(to.to_string()),
        files: Vec::new(),
        hunks: Vec::new(),
        cut: false,
    };
    for pair in paired_entries(repo, changed_files(repo, &old, &new)?)? {
        let file = describe(repo, pair, &mut result, limit)?;
        result.files.push(file);
    }
    Ok(result)
}

fn kind(entry: EntryKind) -> Kind {
    match entry {
        EntryKind::Link => Kind::Link,
        EntryKind::Commit => Kind::Repository,
        EntryKind::Blob | EntryKind::BlobExecutable => Kind::File,
        EntryKind::Tree => unreachable!("tree diffs yield only leaves"),
    }
}

fn describe(repo: &Repository, pair: Pair, result: &mut Diff, limit: usize) -> Result<FileChange> {
    let entry = pair
        .new
        .or(pair.old)
        .expect("a changed path has at least one entry");
    let status = match (pair.old, pair.new) {
        (None, _) => Status::Added,
        (_, None) => Status::Deleted,
        _ if pair.similarity.is_some() => Status::Renamed,
        (Some((a, _)), Some((b, _))) if kind(a) != kind(b) => Status::TypeChanged,
        (Some((_, a)), Some((_, b))) if a == b => Status::Mode,
        _ => Status::Modified,
    };
    let read = |side: Option<(EntryKind, ObjectId)>| match side {
        Some((kind, id)) => content(repo, kind, id),
        None => Ok(Vec::new()),
    };
    let before = read(pair.old)?;
    let after = read(pair.new)?;
    let binary = is_binary(&before) || is_binary(&after);
    let (added, removed) = if binary {
        (None, None)
    } else {
        let input = InternedInput::new(before.as_slice(), after.as_slice());
        let mut edits = Changes::compute(Algorithm::Myers, &input);
        edits.postprocess_no_heuristic(&input);
        // Only a prefix of whole hunks can be represented. Never replace
        // bytes in a line or emit a later hunk across a gap in the patch.
        if !result.cut && append_hunks(result, limit, &input, &edits).is_err() {
            result.cut = true;
        }
        (
            Some(edits.count_additions().into()),
            Some(edits.count_removals().into()),
        )
    };
    let FilePath { path, path_bytes } = FilePath::from_bytes(&pair.new_path);
    Ok(FileChange {
        path,
        path_bytes,
        old_path: pair
            .similarity
            .map(|_| FilePath::from_bytes(&pair.old_path)),
        kind: kind(entry.0),
        status,
        old: pair.old.map(|(_, id)| id.to_string()),
        new: pair.new.map(|(_, id)| id.to_string()),
        added,
        removed,
        binary,
    })
}

fn append_hunks(
    result: &mut Diff,
    limit: usize,
    input: &InternedInput<&[u8]>,
    edits: &Changes,
) -> std::result::Result<(), std::str::Utf8Error> {
    const CONTEXT: u32 = 3;
    let mut parts = edits.hunks().peekable();
    while let Some(first) = parts.next() {
        if result.hunks.len() >= limit {
            result.cut = true;
            break;
        }
        let mut old = first.before.start.saturating_sub(CONTEXT);
        let new = first.after.start.saturating_sub(CONTEXT);
        let mut hunk = Hunk {
            old_start: old + 1,
            new_start: new + 1,
            lines: Vec::new(),
        };
        let mut part = first;
        let text = |token| from_utf8(input.interner[token]).map(str::to_owned);
        loop {
            while old < part.before.start {
                hunk.lines.push(Line {
                    kind: LineKind::Context,
                    text: text(input.before[old as usize])?,
                });
                old += 1;
            }
            for position in part.before.clone() {
                hunk.lines.push(Line {
                    kind: LineKind::Removed,
                    text: text(input.before[position as usize])?,
                });
            }
            for position in part.after.clone() {
                hunk.lines.push(Line {
                    kind: LineKind::Added,
                    text: text(input.after[position as usize])?,
                });
            }
            old = part.before.end;
            if let Some(next) = parts.next_if(|next| next.before.start - old <= 2 * CONTEXT) {
                part = next;
            } else {
                break;
            }
        }
        for pos in old..(old + CONTEXT).min(input.before.len() as u32) {
            hunk.lines.push(Line {
                kind: LineKind::Context,
                text: text(input.before[pos as usize])?,
            });
        }
        if input.before.is_empty() {
            hunk.old_start = 0;
        }
        if input.after.is_empty() {
            hunk.new_start = 0;
        }
        result.hunks.push(hunk);
    }
    Ok(())
}

/// Project the raw header without walking or caching its parents.
pub fn brief(repo: &Repository, key: Repo, id: ObjectId) -> Result<CommitBrief> {
    let commit = repo.find_commit(id)?;
    let decoded = commit.decode()?;
    let author = decoded.author()?.trim();
    let committer = decoded.committer()?.trim();
    let message = gix::objs::commit::MessageRef::from_bytes(decoded.message);
    let ids = super::super::lookup::trailer_ids(decoded.message);
    Ok(CommitBrief {
        repo: key,
        hash: CommitId(id.to_string()),
        parents: commit
            .parent_ids()
            .map(|p| CommitId(p.to_string()))
            .collect(),
        title: from_utf8(message.title)?.to_owned(),
        body: from_utf8(message.body.unwrap_or_default())?.to_owned(),
        author: format!("{} <{}>", from_utf8(author.name)?, from_utf8(author.email)?),
        committer: format!(
            "{} <{}>",
            from_utf8(committer.name)?,
            from_utf8(committer.email)?
        ),
        authored_at: Time::from_seconds(author.time()?.seconds)?,
        committed_at: Time::from_seconds(committer.time()?.seconds)?,
        co_authors: decoded
            .co_authored_by_trailers()
            .map(|trailer| from_utf8(&trailer.value).map(str::to_owned))
            .collect::<std::result::Result<_, _>>()?,
        trailer_change: match ids.as_slice() {
            [one] => Some(ChangeId(one.clone())),
            _ => None,
        },
    })
}

/// A root is the only commit compared to the empty tree. At the shallow
/// boundary the missing comparison must not look like a root's additions.
pub fn patch(repo: &Repository, id: ObjectId, limit: usize) -> Result<Known<Diff>> {
    if crate::repo::at_boundary(repo, &crate::repo::shallow_boundary(repo)?, id)? {
        return Ok(Known::Unknown {
            reason: Reason::Shallow,
        });
    }
    let first = repo
        .find_commit(id)?
        .parent_ids()
        .next()
        .map(|p| p.detach());
    Ok(Known::Ok {
        value: compare(repo, first, id, limit)?,
    })
}

pub fn commit(repo: &Repository, key: Repo, id: ObjectId) -> Result<Known<Commit>> {
    match patch(repo, id, 0)? {
        Known::Ok { value } => Ok(Known::Ok {
            value: brief(repo, key, id)?.with_files(value.files),
        }),
        Known::Unknown { reason } => Ok(Known::Unknown { reason }),
        Known::Loading => Ok(Known::Loading),
    }
}
