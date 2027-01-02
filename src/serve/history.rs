//! Where the lines of a file come from, and the Records that changed it. Reads objects only, never a checkout.
use super::files;
use super::records::Stand;
use super::snapshot;
use crate::overview::Tool;
use gix::bstr::{BString, ByteSlice};
use gix::object::tree::EntryKind;
use gix::ObjectId;
use std::cell::Cell;
use std::collections::{BinaryHeap, HashMap};
use std::time::{Duration, Instant};
use stw_model::web::{
    ContentKind, FileChange, WebAnnotation, WebBlameBlock, WebHistory, WebHistoryEntry,
};

/// The entries that one history holds, and the Records that one search reads, for as long as `PATIENCE`.
const ENTRIES: usize = 200;
const SEARCHED: usize = 50_000;
/// What finding the Records of the lines may read before it gives up.
const OBJECTS: usize = 1_000_000;
/// The bytes of file versions that it may read. The diff of gix keeps each version it has read until the answer
/// is there, so this is also what bounds its memory.
const BYTES: u64 = 256 << 20;
const PATIENCE: Duration = Duration::from_secs(10);

pub(super) fn annotate(key: &str, stand: Stand, path: &str) -> Option<WebAnnotation> {
    let record = stand.record?;
    let (kind, body, _) = files::read(&stand.repo, record, path);
    let found = (kind == ContentKind::Text)
        .then(|| blocks(&stand.repo, record, path, OBJECTS, BYTES))
        .flatten();
    Some(WebAnnotation {
        api: "v1".into(),
        repository: key.to_owned(),
        name: stand.name,
        at: record.to_string(),
        path: path.to_owned(),
        kind,
        unavailable: kind == ContentKind::Text && found.is_none(),
        body,
        blocks: found.unwrap_or_default(),
    })
}

/// The objects of a repository, until enough are read or enough time has passed. The blame of gix has no other
/// way to stop it. The time is looked at when an object is asked for; one comparison runs to its end.
struct Budget<'a> {
    objects: &'a gix::OdbHandle,
    left: Cell<usize>,
    bytes: Cell<u64>,
    until: Instant,
}

impl Budget<'_> {
    fn spend(&self) -> gix::Result<()> {
        let left = self.left.get();
        if left == 0 || Instant::now() > self.until {
            return Err(used_up());
        }
        self.left.set(left - 1);
        Ok(())
    }
}

fn used_up() -> gix::Error {
    gix::error::Error::from_error(std::io::Error::other("the budget is used up"))
}

impl gix::objs::Find for Budget<'_> {
    fn try_find<'a>(
        &self,
        id: &gix::oid,
        buffer: &'a mut Vec<u8>,
    ) -> gix::Result<Option<gix::objs::Data<'a>>> {
        self.spend()?;
        let found = gix::objs::Find::try_find(self.objects, id, buffer)?;
        // Only file versions are kept; trees and Records are read into the same buffer again and again.
        if let Some(data) = &found {
            if data.kind == gix::objs::Kind::Blob {
                let left = self.bytes.get().checked_sub(data.data.len() as u64);
                self.bytes.set(left.ok_or_else(used_up)?);
            }
        }
        Ok(found)
    }
}

impl gix::objs::FindHeader for Budget<'_> {
    fn try_header(&self, id: &gix::oid) -> gix::Result<Option<gix::objs::Header>> {
        self.spend()?;
        gix::objs::FindHeader::try_header(self.objects, id)
    }
}

fn blocks(
    repo: &gix::Repository,
    record: ObjectId,
    path: &str,
    objects: usize,
    bytes: u64,
) -> Option<Vec<WebBlameBlock>> {
    let mut cache = repo.diff_resource_cache_for_tree_diff().ok()?;
    let found = gix::blame::file(
        Budget {
            objects: &repo.objects,
            left: Cell::new(objects),
            bytes: Cell::new(bytes),
            until: Instant::now() + PATIENCE,
        },
        gix::blame::Start::Commit(record),
        repo.commit_graph_if_enabled().ok().flatten(),
        &mut cache,
        path.as_bytes().as_bstr(),
        gix::blame::Options {
            diff_algorithm: repo.diff_algorithm().ok()?,
            ranges: Default::default(),
            since: None,
            rewrites: Some(Default::default()),
            debug_track_path: false,
        },
    )
    .ok()?;
    let mut entries = found.entries;
    entries.sort_by_key(|entry| entry.start_in_blamed_file);
    let mut out: Vec<WebBlameBlock> = Vec::new();
    for entry in entries {
        let (start, len) = (
            u64::from(entry.start_in_blamed_file),
            u64::from(entry.len.get()),
        );
        let id = entry.commit_id.to_string();
        match out.last_mut() {
            Some(last) if last.record == id && last.start + last.len == start => last.len += len,
            _ => {
                let commit = repo.find_commit(entry.commit_id).ok()?;
                let author = commit.author().ok()?;
                out.push(WebBlameBlock {
                    start,
                    len,
                    record: id,
                    author: author.name.to_str_lossy().into_owned(),
                    time: commit.time().ok()?.seconds,
                    subject: subject(&commit),
                });
            }
        }
    }
    Some(out)
}

fn subject(commit: &gix::Commit<'_>) -> String {
    let message = commit.message_raw_sloppy().to_str_lossy();
    message.lines().next().unwrap_or_default().to_owned()
}

pub(super) fn history(key: &str, stand: Stand, path: &str) -> Option<WebHistory> {
    let record = stand.record?;
    let until = Instant::now() + PATIENCE;
    let late = || Instant::now() > until;
    let found = walk(&stand.repo, record, path, SEARCHED, ENTRIES, &late);
    Some(WebHistory {
        api: "v1".into(),
        repository: key.to_owned(),
        at: record.to_string(),
        path: path.to_owned(),
        entries: found
            .entries
            .into_iter()
            .map(|(id, mut entry)| {
                entry.task = stand.task(&id);
                entry
            })
            .collect(),
        name: stand.name,
        more: found.more,
        stopped: found.stopped,
        unread: found.unread,
    })
}

#[derive(Default)]
struct Walked {
    entries: Vec<(ObjectId, WebHistoryEntry)>,
    more: bool,
    stopped: bool,
    unread: bool,
}

/// The file at `path` in a Record: its kind and object.
fn held(
    repo: &gix::Repository,
    tree: ObjectId,
    path: &str,
) -> Option<Option<(EntryKind, ObjectId)>> {
    let tree = repo.find_tree(tree).ok()?;
    let entry = tree.lookup_entry(path.split('/')).ok()?;
    Some(
        entry
            .map(|entry| (entry.mode().kind(), entry.object_id()))
            .filter(|(kind, _)| *kind != EntryKind::Tree),
    )
}

/// The name that `path` of the tree `new` had in `old`, and whether the file was copied from there.
fn came_from(
    repo: &gix::Repository,
    old: ObjectId,
    new: ObjectId,
    path: &str,
) -> Option<(String, bool)> {
    use gix::diff::rewrites::{Copies, CopySource};
    use gix::diff::tree_with_rewrites::Change;
    let (old, new) = (repo.find_tree(old).ok()?, repo.find_tree(new).ok()?);
    let rewrites = gix::diff::Rewrites {
        copies: Some(Copies {
            source: CopySource::FromSetOfModifiedFilesAndAllSources,
            percentage: Some(0.5),
        }),
        percentage: Some(0.5),
        limit: 1000,
        track_empty: false,
    };
    let options = gix::diff::Options::default().with_rewrites(Some(rewrites));
    let changes = repo.diff_tree_to_tree(&old, &new, options).ok()?;
    changes.into_iter().find_map(|change| match change {
        Change::Rewrite {
            source_location,
            location,
            copy,
            ..
        } if location == BString::from(path) => {
            Some((source_location.to_str().ok()?.to_owned(), copy))
        }
        _ => None,
    })
}

/// From `start` backwards, newest first, with the name the file has on each line of history. A merge is not an
/// entry: what it brought is listed at the Records that made it. `late` says that the time is up.
fn walk(
    repo: &gix::Repository,
    start: ObjectId,
    path: &str,
    searched: usize,
    wanted: usize,
    late: &dyn Fn() -> bool,
) -> Walked {
    let mut out = Walked::default();
    let time_of = |id: ObjectId| repo.find_commit(id).ok()?.time().ok().map(|t| t.seconds);
    // The name to look for in each Record that is still to be read.
    let mut names: HashMap<ObjectId, String> = HashMap::from([(start, path.to_owned())]);
    let mut queue = BinaryHeap::new();
    queue.push((
        time_of(start).unwrap_or_default(),
        std::cmp::Reverse(0usize),
        start,
    ));
    let mut queued = 0;
    let mut read = 0;
    while let Some((time, _, id)) = queue.pop() {
        if read >= searched || late() {
            out.stopped = true;
            break;
        }
        read += 1;
        let Some(name) = names.get(&id).cloned() else {
            continue;
        };
        let Ok(commit) = repo.find_commit(id) else {
            out.unread = true;
            continue;
        };
        let Ok(tree) = commit.tree_id().map(|tree| tree.detach()) else {
            out.unread = true;
            continue;
        };
        let parents: Vec<ObjectId> = commit.parent_ids().map(|id| id.detach()).collect();
        let mut olds = Vec::with_capacity(parents.len());
        for parent in &parents {
            let old = repo
                .find_commit(*parent)
                .ok()
                .and_then(|commit| commit.tree_id().ok().map(|tree| tree.detach()));
            match old {
                Some(old) => olds.push(Some((*parent, old))),
                None => {
                    out.unread = true;
                    olds.push(None);
                }
            }
        }
        // The same tree as the only parent: nothing changed here.
        let same = matches!(olds.as_slice(), [Some((_, old))] if *old == tree);
        let here = if same { None } else { held(repo, tree, &name) };
        let mut follow: Vec<(ObjectId, String)> = Vec::new();
        let mut change = None;
        match olds.as_slice() {
            [Some((parent, _))] if same => follow.push((*parent, name.clone())),
            [] => {
                if parents.is_empty() && matches!(here, Some(Some(_))) {
                    change = Some((FileChange::Added, None));
                }
            }
            [Some((parent, old))] => {
                let before = held(repo, *old, &name);
                let mut next = name.clone();
                match (here, before) {
                    (Some(now), Some(before)) if now == before => {}
                    (Some(Some(_)), Some(Some(_))) => change = Some((FileChange::Modified, None)),
                    (Some(None), Some(Some(_))) => change = Some((FileChange::Deleted, None)),
                    (Some(Some(_)), Some(None)) => match came_from(repo, *old, tree, &name) {
                        Some((source, copy)) => {
                            let how = if copy {
                                FileChange::Copied
                            } else {
                                FileChange::Renamed
                            };
                            change = Some((how, Some(source.clone())));
                            next = source;
                        }
                        None => change = Some((FileChange::Added, None)),
                    },
                    (Some(None), Some(None)) => {}
                    _ => out.unread = true,
                }
                follow.push((*parent, next));
            }
            merged => {
                for (parent, old) in merged.iter().flatten() {
                    // Each side may have to be compared with all its files.
                    if late() {
                        out.stopped = true;
                        return out;
                    }
                    let next = match (here, held(repo, *old, &name)) {
                        (Some(Some(_)), Some(None)) => came_from(repo, *old, tree, &name)
                            .map_or_else(|| name.clone(), |(source, _)| source),
                        _ => name.clone(),
                    };
                    follow.push((*parent, next));
                }
            }
        }
        if let Some((change, from)) = change {
            if out.entries.len() >= wanted {
                out.more = true;
                break;
            }
            let author = commit.author().ok();
            out.entries.push((
                id,
                WebHistoryEntry {
                    record: id.to_string(),
                    time,
                    author: author
                        .map(|author| author.name.to_str_lossy().into_owned())
                        .unwrap_or_default(),
                    tool: Tool::of_message(&commit.message_raw_sloppy().to_str_lossy())
                        .map(snapshot::tool),
                    subject: subject(&commit),
                    change,
                    path: name.clone(),
                    from,
                    task: None,
                },
            ));
        }
        for (parent, name) in follow {
            if let std::collections::hash_map::Entry::Vacant(free) = names.entry(parent) {
                free.insert(name);
                queued += 1;
                queue.push((
                    time_of(parent).unwrap_or_default(),
                    std::cmp::Reverse(queued),
                    parent,
                ));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gix::objs::tree::{Entry, EntryKind};

    #[test]
    fn a_history_stops_at_its_limits_and_says_so_and_a_blame_gives_up_at_its_budget() {
        let temp = tempfile::tempdir().unwrap();
        gix::init(temp.path()).unwrap();
        let repo = crate::repo::open(temp.path()).unwrap();
        // Five commits that each change the one file.
        let mut head = None;
        for n in 0..5 {
            let blob = repo
                .write_blob(format!("first\nline {n}\n"))
                .unwrap()
                .detach();
            let entries = vec![Entry {
                mode: EntryKind::Blob.into(),
                filename: "a.txt".into(),
                oid: blob,
            }];
            let tree = repo.write_object(gix::objs::Tree { entries }).unwrap();
            let who = gix::actor::Signature {
                name: "Test".into(),
                email: "test@example.invalid".into(),
                time: gix::date::Time::new(1_000_000 + n, 0),
            };
            let commit = gix::objs::Commit {
                tree: tree.detach(),
                parents: head.into_iter().collect(),
                author: who.clone(),
                committer: who,
                encoding: None,
                message: format!("change {n}").into(),
                extra_headers: Vec::new(),
            };
            head = Some(repo.write_object(commit).unwrap().detach());
        }
        let head = head.unwrap();
        let later = || false;
        let all = walk(&repo, head, "a.txt", 100, 100, &later);
        assert_eq!(
            (all.entries.len(), all.more, all.stopped),
            (5, false, false)
        );
        let few = walk(&repo, head, "a.txt", 100, 3, &later);
        assert_eq!((few.entries.len(), few.more, few.stopped), (3, true, false));
        let exact = walk(&repo, head, "a.txt", 100, 5, &later);
        assert_eq!((exact.entries.len(), exact.more), (5, false));
        let short = walk(&repo, head, "a.txt", 2, 100, &later);
        assert_eq!((short.entries.len(), short.stopped), (2, true));
        // No time left: nothing is listed, and the answer says that the search ended.
        let late = walk(&repo, head, "a.txt", 100, 100, &|| true);
        assert_eq!((late.entries.len(), late.stopped), (0, true));
        assert!(blocks(&repo, head, "a.txt", OBJECTS, BYTES).is_some());
        assert!(blocks(&repo, head, "a.txt", 2, BYTES).is_none());
        // Five versions of thirteen bytes each: with less than that there is no answer, not a part of one.
        assert!(blocks(&repo, head, "a.txt", OBJECTS, 1000).is_some());
        assert!(blocks(&repo, head, "a.txt", OBJECTS, 64).is_none());
    }

    /// A Record of the one file `a.txt`, made `n` seconds after the first.
    fn record(repo: &gix::Repository, text: &str, parents: &[ObjectId], n: i64) -> ObjectId {
        let blob = repo.write_blob(text).unwrap().detach();
        let entries = vec![Entry {
            mode: EntryKind::Blob.into(),
            filename: "a.txt".into(),
            oid: blob,
        }];
        let who = gix::actor::Signature {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            time: gix::date::Time::new(1_000_000 + n, 0),
        };
        let commit = gix::objs::Commit {
            tree: repo
                .write_object(gix::objs::Tree { entries })
                .unwrap()
                .detach(),
            parents: parents.iter().copied().collect(),
            author: who.clone(),
            committer: who,
            encoding: None,
            message: format!("change {n}").into(),
            extra_headers: Vec::new(),
        };
        repo.write_object(commit).unwrap().detach()
    }

    #[test]
    fn no_object_is_read_after_the_time_of_a_blame_is_up() {
        let temp = tempfile::tempdir().unwrap();
        gix::init(temp.path()).unwrap();
        let repo = crate::repo::open(temp.path()).unwrap();
        let budget = |until| Budget {
            objects: &repo.objects,
            left: Cell::new(1),
            bytes: Cell::new(BYTES),
            until,
        };
        assert!(budget(Instant::now() - PATIENCE).spend().is_err());
        let in_time = budget(Instant::now() + PATIENCE);
        assert!(in_time.spend().is_ok());
        assert!(in_time.spend().is_err());
    }

    #[test]
    fn the_time_is_looked_at_for_each_side_of_a_merge() {
        let temp = tempfile::tempdir().unwrap();
        gix::init(temp.path()).unwrap();
        let repo = crate::repo::open(temp.path()).unwrap();
        let base = record(&repo, "one\n", &[], 0);
        let side = record(&repo, "one\n", &[base], 1);
        let first = record(&repo, "two\n", &[base], 2);
        let merge = record(&repo, "two\n", &[first, side], 3);
        let all = walk(&repo, merge, "a.txt", 100, 100, &|| false);
        assert_eq!((all.entries.len(), all.stopped), (2, false));
        // Up at the third look, which is the one for the second side: nothing after the merge is read.
        let looks = Cell::new(0);
        let late = || {
            looks.set(looks.get() + 1);
            looks.get() >= 3
        };
        let cut = walk(&repo, merge, "a.txt", 100, 100, &late);
        assert_eq!((cut.entries.len(), cut.stopped), (0, true));
    }

    #[test]
    fn neighbouring_lines_of_one_record_are_one_block() {
        let temp = tempfile::tempdir().unwrap();
        gix::init(temp.path()).unwrap();
        let repo = crate::repo::open(temp.path()).unwrap();
        let first = record(&repo, "a\nx\nb\n", &[], 0);
        let second = record(&repo, "a\nb\n", &[first], 1);
        let found = blocks(&repo, second, "a.txt", OBJECTS, BYTES).unwrap();
        let shown: Vec<_> = found.iter().map(|b| (b.start, b.len, &b.record)).collect();
        assert_eq!(shown, [(0, 2, &first.to_string())]);
    }
}
