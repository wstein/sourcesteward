//! What the page of one Task shows. The browser names a served repository, a Task, a commit of that Task and a
//! position in a list of files: each is looked up in what was read here, none reaches the disk.
use super::numbers::Numbers;
use super::snapshot;
use crate::overview::{self, State};
use crate::repo;
use crate::task::changes::{self, Disk, Entry, New, Sides};
use crate::task::work::{self, Own};
use gix::bstr::ByteSlice;
use gix::objs::tree::EntryKind;
use gix::ObjectId;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use stw_model::web::{
    FileKind, FileStatus, LineKind, WebCommit, WebCommitPage, WebDiff, WebFile, WebFiles, WebLine,
    WebRelease, WebSubject, WebSync, WebTaskPage, WebWork,
};

pub(super) const BUDGET: Duration = Duration::from_secs(10);
const RECORDS: usize = 200;
const UNASSIGNED: usize = 50;
const FILES: usize = 1000;
/// The limits of one diff, as in the present viewer, and of one line.
const LINES: usize = 3000;
const TEXT: usize = 256 * 1024;
const LINE: usize = 2000;
const MESSAGE: usize = 4000;
const BRANCHES: usize = 20;
const TAGS: usize = 500;
const RAISED: usize = 20;

struct Found {
    root: PathBuf,
    name: String,
    task: overview::Task,
    repo: gix::Repository,
    /// The checkout of the claim, opened, and its head.
    checkout: Option<(gix::Repository, ObjectId)>,
    /// The Records of all Tasks, and what of the checkout is this Task's own.
    others: Arc<HashSet<ObjectId>>,
    own: Option<Own>,
}

fn find(roots: &[PathBuf], key: &str, id: &str) -> Option<Found> {
    let (root, name) = snapshot::served(roots, key)?;
    let all = overview::tasks(&root).ok()??.tasks;
    let others = snapshot::records(&all);
    let task = all.into_iter().find(|task| task.id == id)?;
    let checkout = task.worktree.as_deref().and_then(|dir| {
        let repo = repo::open(dir).ok()?;
        let head = repo.head_id().ok()?.detach();
        Some((repo, head))
    });
    let own = match (&checkout, task.base) {
        (Some((repo, head)), Some(base)) => Some(work::own(repo, &task, *head, base, &others)),
        _ => None,
    };
    Some(Found {
        others,
        own,
        repo: repo::open(&root).ok()?,
        root,
        name,
        task,
        checkout,
    })
}

impl Found {
    /// The commits a browser may ask for: the base, the Records and what the checkout holds beyond them.
    fn unassigned(&self) -> Option<Vec<ObjectId>> {
        self.own.as_ref()?.unassigned.clone()
    }

    fn knows(&self, id: ObjectId) -> bool {
        self.task.base == Some(id)
            || self.task.history.contains(&id)
            || self.unassigned().is_some_and(|all| all.contains(&id))
    }

    /// From the base to the checkout, without one to the youngest Record.
    fn net(&self, deadline: Instant) -> Option<(&gix::Repository, Vec<Entry>, Option<PathBuf>)> {
        self.task.base?;
        let (repo, head, top) = match &self.checkout {
            Some((repo, head)) => (repo, *head, Some(repo.workdir()?.to_owned())),
            None => (&self.repo, self.task.recorded?, None),
        };
        // Where the own work cannot be told apart, only what is not committed is listed.
        let from = match &self.own {
            Some(own) => own.base.unwrap_or(head),
            None => self.task.base?,
        };
        let old = repo.find_commit(from).ok()?.tree().ok()?;
        let new = repo.find_commit(head).ok()?.tree().ok()?;
        let entries = changes::between(repo, &old, &new, top.as_deref(), deadline).ok()?;
        Some((repo, entries, top))
    }
}

/// A commit against its first parent.
fn of_commit(repo: &gix::Repository, id: ObjectId, deadline: Instant) -> Option<Vec<Entry>> {
    let commit = repo.find_commit(id).ok()?;
    let old = match commit.parent_ids().next() {
        Some(parent) => repo.find_commit(parent.detach()).ok()?.tree().ok()?,
        None => repo.empty_tree(),
    };
    changes::between(repo, &old, &commit.tree().ok()?, None, deadline).ok()
}

/// The list row of each entry, its lines counted until the time is up.
fn files(
    repo: &gix::Repository,
    entries: &[Entry],
    top: Option<&Path>,
    deadline: Instant,
) -> WebFiles {
    let mut disk = top.and_then(|top| Disk::new(repo, top).ok());
    let files = entries
        .iter()
        .take(FILES)
        .map(|entry| {
            // Without the reader of the checkout its files are not read, a secret one never.
            let sides = (Instant::now() < deadline && (top.is_none() || disk.is_some()))
                .then(|| changes::sides(repo, entry, disk.as_mut()).ok())
                .flatten();
            let counts = match &sides {
                Some(Sides::Text(old, new)) => Some(changes::count(old, new)),
                _ => None,
            };
            let kind_of = |side: Option<EntryKind>| side.map(mode);
            let new_kind = match entry.new {
                New::Object(kind, _) | New::Disk(kind) => Some(kind),
                New::Gone => None,
            };
            let modes = (kind_of(entry.old.map(|(kind, _)| kind)), kind_of(new_kind));
            WebFile {
                path: entry.path.to_str_lossy().into_owned(),
                old_path: (entry.old_path.as_ref()).map(|path| path.to_str_lossy().into_owned()),
                similarity: entry.similarity,
                status: match (entry.old_path.is_some(), entry.old, entry.new) {
                    (true, ..) => FileStatus::Renamed,
                    (false, None, _) => FileStatus::Added,
                    (false, Some(_), New::Gone) => FileStatus::Deleted,
                    _ => FileStatus::Modified,
                },
                kind: kind(sides.as_ref()),
                added: counts.map(|found| found.0),
                removed: counts.map(|found| found.1),
                mode: match modes {
                    (Some(old), Some(new)) if old != new => Some(format!("{old} → {new}")),
                    _ => None,
                },
                unsaved: entry.unsaved,
                untracked: entry.untracked,
            }
        })
        .collect();
    WebFiles {
        files,
        total: entries.len() as u64,
    }
}

fn mode(kind: EntryKind) -> &'static str {
    crate::patch_id::mode_str(kind)
}

fn kind(sides: Option<&Sides>) -> FileKind {
    match sides {
        Some(Sides::Text(..)) => FileKind::Text,
        Some(Sides::Binary) => FileKind::Binary,
        Some(Sides::Large) => FileKind::Large,
        Some(Sides::Submodule(..)) => FileKind::Submodule,
        Some(Sides::Secret) => FileKind::Secret,
        Some(Sides::Filtered) => FileKind::Filtered,
        None => FileKind::Unread,
    }
}

fn diff(repo: &gix::Repository, entry: &Entry, top: Option<&Path>) -> WebDiff {
    let mut disk = top.and_then(|top| Disk::new(repo, top).ok());
    let sides = (top.is_none() || disk.is_some())
        .then(|| changes::sides(repo, entry, disk.as_mut()).ok())
        .flatten();
    let mut out = WebDiff {
        path: entry.path.to_str_lossy().into_owned(),
        kind: kind(sides.as_ref()),
        lines: Vec::new(),
        cut: false,
        old_record: None,
        new_record: None,
        records: None,
        more: false,
    };
    match &sides {
        Some(Sides::Submodule(old, new)) => {
            out.old_record = old.map(|id| id.to_string());
            out.new_record = new.map(|id| id.to_string());
        }
        // Equal lines side by side would say nothing.
        Some(Sides::Text(old, new)) if old != new && without_cr(old) == without_cr(new) => {
            out.lines.push(note("Only the line endings differ"));
        }
        Some(Sides::Text(old, new)) => lines(old, new, &mut out),
        _ => {}
    }
    out
}

fn without_cr(data: &[u8]) -> Vec<u8> {
    data.replace(b"\r\n", b"\n")
}

/// A line that says something about the diff and is none of the file.
fn note(text: &str) -> WebLine {
    WebLine {
        kind: LineKind::Note,
        old: None,
        new: None,
        text: text.into(),
    }
}

fn lines(old: &[u8], new: &[u8], out: &mut WebDiff) {
    let mut bytes = 0;
    for hunk in crate::patch_id::unified(old, new) {
        let count = |sign| {
            let lines = hunk.lines.iter();
            lines.filter(|(found, _)| *found != sign).count() as u32
        };
        let (before, after) = (count(b'+'), count(b'-'));
        // An empty side starts before its first line, as Git writes it.
        let header = format!(
            "@@ -{},{before} +{},{after} @@",
            hunk.old_start + u32::from(before > 0),
            hunk.new_start + u32::from(after > 0),
        );
        out.lines.push(WebLine {
            kind: LineKind::Hunk,
            old: None,
            new: None,
            text: header,
        });
        let (mut a, mut b) = (hunk.old_start, hunk.new_start);
        for (sign, line) in hunk.lines {
            if out.lines.len() >= LINES || bytes >= TEXT {
                out.cut = true;
                return;
            }
            let whole = line.ends_with(b"\n");
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            let mut text = line.to_str_lossy().into_owned();
            if let Some((at, _)) = text.char_indices().nth(LINE) {
                text.truncate(at);
                text.push('…');
                out.cut = true;
            }
            bytes += text.len();
            let next = |counter: &mut u32| {
                *counter += 1;
                Some(*counter)
            };
            let (kind, old, new) = match sign {
                b'-' => (LineKind::Removed, next(&mut a), None),
                b'+' => (LineKind::Added, None, next(&mut b)),
                _ => (LineKind::Context, next(&mut a), next(&mut b)),
            };
            out.lines.push(WebLine {
                kind,
                old,
                new,
                text,
            });
            if !whole {
                out.lines.push(note("No newline at end of file"));
            }
        }
    }
}

pub(super) fn commit(
    repo: &gix::Repository,
    id: ObjectId,
    stream: Option<ObjectId>,
    deadline: Instant,
) -> Option<WebCommit> {
    let found = repo.find_commit(id).ok()?;
    let message = found.message_raw().ok()?.to_str_lossy().into_owned();
    let mut out = WebCommit {
        id: id.to_string(),
        subject: message.lines().next().unwrap_or_default().to_owned(),
        author: found.author().ok()?.name.to_str_lossy().into_owned(),
        time: found.time().ok()?.seconds,
        files: None,
        added: None,
        removed: None,
        tool: crate::overview::Tool::of_message(&message).map(snapshot::tool),
        on_stream: stream.is_some_and(|tip| repo::is_ancestor(repo, id, tip).unwrap_or(false)),
    };
    if Instant::now() < deadline {
        if let Some(entries) = of_commit(repo, id, deadline) {
            let found = files(repo, &entries, None, deadline).files;
            out.files = Some(entries.len() as u64);
            let sum = |number: fn(&WebFile) -> Option<u64>| {
                (found.len() == entries.len())
                    .then(|| {
                        found
                            .iter()
                            .filter(|file| file.kind != FileKind::Binary)
                            .map(number)
                            .sum::<Option<u64>>()
                    })
                    .flatten()
            };
            out.added = sum(|file| file.added);
            out.removed = sum(|file| file.removed);
        }
    }
    Some(out)
}

/// The body of a message without the trailers at its end.
fn body(message: &str) -> Option<String> {
    let mut lines: Vec<&str> = message.lines().skip(1).collect();
    while lines.last().is_some_and(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower.is_empty()
            || ["stw-id:", "co-authored-by:", "signed-off-by:"]
                .iter()
                .any(|key| lower.starts_with(key))
    }) {
        lines.pop();
    }
    let text = lines.join("\n").trim().to_owned();
    (!text.is_empty()).then(|| shortened(&text).0)
}

fn shortened(text: &str) -> (String, bool) {
    match text.char_indices().nth(MESSAGE) {
        Some((at, _)) => (text[..at].to_owned(), true),
        None => (text.to_owned(), false),
    }
}

/// The commits between the two ids of a submodule, read from its clone in `folder`. The path is one of the tree of
/// the repository, and no part of it may be a link.
fn raised(folder: &Path, path: &gix::bstr::BStr, out: &mut WebDiff) {
    let (Some(old), Some(new)) = (&out.old_record, &out.new_record) else {
        return;
    };
    let id = |text: &String| ObjectId::from_hex(text.as_bytes()).ok();
    let (Some(old), Some(new)) = (id(old), id(new)) else {
        return;
    };
    let Ok(relative) = gix::path::from_bstr(path) else {
        return;
    };
    let dir = folder.join(&relative);
    let linked = dir
        .ancestors()
        .take_while(|part| *part != folder)
        .any(|part| std::fs::symlink_metadata(part).is_ok_and(|meta| meta.is_symlink()));
    // Without its own `.git` the folder is no clone, and opening it would find the repository around it.
    if linked || !dir.join(".git").exists() {
        return;
    }
    let Ok(repo) = repo::open(&dir) else {
        return;
    };
    let Ok(walk) = repo.rev_walk([new]).with_hidden([old]).all() else {
        return;
    };
    let mut commits = Vec::new();
    for info in walk.take(RAISED + 1) {
        let Ok(info) = info else { return };
        let Ok(commit) = repo.find_commit(info.id) else {
            return;
        };
        let Ok(message) = commit.message_raw() else {
            return;
        };
        let message = message.to_str_lossy();
        commits.push(WebSubject {
            id: info.id.to_string(),
            subject: message.lines().next().unwrap_or_default().to_owned(),
        });
    }
    out.more = commits.len() > RAISED;
    commits.truncate(RAISED);
    out.records = Some(commits);
}

/// The local Git branches that hold the Record; empty when only the Stream's own one does.
fn branches(
    repo: &gix::Repository,
    record: ObjectId,
    stream: Option<&str>,
    deadline: Instant,
) -> Vec<String> {
    let own = stream.and_then(|branch| branch.strip_prefix("refs/heads/"));
    let found: Vec<String> = repo::local_branches(repo)
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, tip)| {
            Instant::now() < deadline && repo::is_ancestor(repo, record, *tip).unwrap_or(false)
        })
        .map(|(name, _)| name)
        .take(BRANCHES)
        .collect();
    match found.iter().all(|name| Some(name.as_str()) == own) {
        true => Vec::new(),
        false => found,
    }
}

/// Where the work stands against its Stream: the checkout, without one the youngest Record. The badge rests on the
/// same reading of the checkout; what it cannot tell has no numbers here either.
fn sync(found: &Found) -> Option<WebSync> {
    let repo = &found.repo;
    let branch = found.task.branch.as_deref()?;
    let record = *found.task.history.last()?;
    let (head, from) = match &found.checkout {
        Some((_, head)) => (*head, found.own.as_ref()?.base),
        None => (record, found.task.base),
    };
    let tip = repo::resolve(repo, branch)?;
    let stream = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    let there = repo::is_ancestor(repo, head, tip).ok()?;
    // A checkout on the Stream says nothing about Records that are not there.
    let replayed = found.task.on_stream || found.own.as_ref().is_some_and(|own| own.on_stream);
    let records_apart = there && !replayed && !repo::is_ancestor(repo, record, tip).ok()?;
    let ahead = if there {
        0
    } else {
        repo::range_commits_excluding(repo, head, &[tip, from?])
            .ok()?
            .len() as u64
    };
    Some(WebSync {
        pushed: repo::resolve(repo, &format!("refs/remotes/origin/{stream}")).and_then(|there| {
            repo::is_ancestor(repo, if records_apart { record } else { head }, there).ok()
        }),
        ahead,
        behind: repo::count_range(repo, tip, head).ok()? as u64,
        records_apart,
    })
}

/// The oldest tag, by the time of its commit, that holds the Record.
fn release(
    repo: &gix::Repository,
    record: ObjectId,
    stream: Option<ObjectId>,
    deadline: Instant,
) -> WebRelease {
    let unknown = WebRelease {
        known: false,
        tag: None,
    };
    if !stream.is_some_and(|tip| repo::is_ancestor(repo, record, tip).unwrap_or(false)) {
        return unknown;
    }
    let Ok(references) = repo.references() else {
        return unknown;
    };
    let Ok(tags) = references.tags() else {
        return unknown;
    };
    let mut dated = Vec::new();
    for (at, tag) in tags.enumerate() {
        if at >= TAGS || Instant::now() >= deadline {
            return unknown;
        }
        let Ok(mut tag) = tag else { return unknown };
        let name = tag.name().shorten().to_str_lossy().into_owned();
        // A tag of a tree or a blob holds no commit.
        let Ok(commit) = tag.peel_to_commit() else {
            continue;
        };
        let Ok(time) = commit.time() else { continue };
        dated.push((time.seconds, name, commit.id));
    }
    dated.sort();
    for (_, name, id) in dated {
        if Instant::now() >= deadline {
            return unknown;
        }
        if repo::is_ancestor(repo, record, id).unwrap_or(false) {
            return WebRelease {
                known: true,
                tag: Some(name),
            };
        }
    }
    WebRelease {
        known: true,
        tag: None,
    }
}

fn stream_tip(found: &Found) -> Option<ObjectId> {
    repo::resolve(&found.repo, found.task.branch.as_deref()?)
}

pub(super) fn task(
    roots: &[PathBuf],
    numbers: &Numbers,
    key: &str,
    id: &str,
) -> Option<WebTaskPage> {
    let found = find(roots, key, id)?;
    let deadline = Instant::now() + BUDGET;
    // The head of the page must not wait for the numbers of the overview.
    if let Some(job) = snapshot::job(&found.root, &found.task, &found.others) {
        numbers.put(
            &found.root,
            &found.task,
            overview::work(&job.dir, job.checkout, &job.task, &job.others, deadline),
            deadline,
        );
    }
    let head = snapshot::repository(&found.root, found.name.clone(), numbers)
        .tasks
        .into_iter()
        .find(|task| task.id == id)?;
    let tip = stream_tip(&found);
    let list = |ids: &[ObjectId], most: usize| -> Vec<WebCommit> {
        ids.iter()
            .take(most)
            .filter_map(|id| commit(&found.repo, *id, tip, deadline))
            .collect()
    };
    let youngest: Vec<ObjectId> = found.task.history.iter().rev().copied().collect();
    let net = found.net(deadline);
    Some(WebTaskPage {
        api: "v1".into(),
        task: head,
        base: found
            .task
            .base
            .and_then(|id| commit(&found.repo, id, tip, deadline)),
        predecessor: found.task.predecessor.clone(),
        branches: found
            .task
            .history
            .last()
            .map(|id| branches(&found.repo, *id, found.task.branch.as_deref(), deadline))
            .unwrap_or_default(),
        sync: (!matches!(found.task.state, State::Landed | State::Abandoned))
            .then(|| sync(&found))
            .flatten(),
        release: (found.task.state == State::Landed)
            .then(|| found.task.history.last())
            .flatten()
            .map(|id| release(&found.repo, *id, tip, deadline)),
        checkout: (found.task.worktree.as_ref()).map(|path| path.to_string_lossy().into_owned()),
        checkout_copy: (found.task.worktree.as_ref())
            .and_then(|path| super::shown::copyable(&path.to_string_lossy())),
        records: (found.task.state != State::Unknown && found.task.records.is_some())
            .then(|| list(&youngest, RECORDS)),
        unassigned: found.unassigned().map(|ids| list(&ids, UNASSIGNED)),
        description: youngest.first().and_then(|id| {
            let message = found.repo.find_commit(*id).ok()?;
            body(&message.message_raw().ok()?.to_str_lossy())
        }),
        files: net.map(|(repo, entries, top)| files(repo, &entries, top.as_deref(), deadline)),
    })
}

/// Files and lines of the Records of an ended Task; an open one is counted by the overview.
pub(super) fn ended_numbers(
    roots: &[PathBuf],
    numbers: &Numbers,
    key: &str,
    id: &str,
) -> Option<WebWork> {
    let found = find(roots, key, id)?;
    if !matches!(found.task.state, State::Landed | State::Abandoned) {
        return None;
    }
    let work = numbers.ended(&found.root, &found.task, &found.others)?;
    Some(snapshot::web_work(work))
}

pub(super) fn net_diff(roots: &[PathBuf], key: &str, id: &str, file: usize) -> Option<WebDiff> {
    let found = find(roots, key, id)?;
    let (repo, entries, top) = found.net(Instant::now() + BUDGET)?;
    let entry = entries.get(file)?;
    let mut out = diff(repo, entry, top.as_deref());
    if out.kind == FileKind::Submodule {
        let folder = top.as_deref().unwrap_or(&found.root);
        raised(folder, entry.path.as_ref(), &mut out);
    }
    Some(out)
}

/// What the page of one Record shows of its commit.
pub(super) struct Parts {
    pub record: WebCommit,
    pub message: String,
    pub message_cut: bool,
    pub committer: Option<String>,
    pub patch_id: Option<String>,
    pub files: Option<WebFiles>,
}

/// Of a merge, against its first parent, as its files are shown.
fn patch_id(repo: &gix::Repository, oid: ObjectId) -> Option<ObjectId> {
    let commit = repo.find_commit(oid).ok()?;
    let parents: Vec<_> = commit.parent_ids().collect();
    if parents.len() < 2 {
        return crate::patch_id::commit_patch_id(repo, oid).ok().flatten();
    }
    let before = repo.find_commit(parents[0].detach()).ok()?.tree().ok()?;
    crate::patch_id::tree_diff_patch_id(repo, &before, &commit.tree().ok()?).ok()
}

pub(super) fn record_parts(repo: &gix::Repository, oid: ObjectId) -> Option<Parts> {
    let deadline = Instant::now() + BUDGET;
    let raw = repo.find_commit(oid).ok()?;
    let (message, message_cut) = shortened(&raw.message_raw().ok()?.to_str_lossy());
    Some(Parts {
        record: commit(repo, oid, None, deadline)?,
        message,
        message_cut,
        committer: raw
            .committer()
            .ok()
            .map(|who| who.name.to_str_lossy().into_owned())
            .filter(|who| raw.author().is_ok_and(|author| author.name != who.as_str())),
        patch_id: patch_id(repo, oid).map(|id| id.to_string()),
        files: of_commit(repo, oid, deadline).map(|entries| files(repo, &entries, None, deadline)),
    })
}

pub(super) fn record_diff(
    repo: &gix::Repository,
    root: &Path,
    oid: ObjectId,
    file: usize,
) -> Option<WebDiff> {
    let entries = of_commit(repo, oid, Instant::now() + BUDGET)?;
    let entry = entries.get(file)?;
    let mut out = diff(repo, entry, None);
    if out.kind == FileKind::Submodule {
        raised(root, entry.path.as_ref(), &mut out);
    }
    Some(out)
}

/// The checked commit of a Task, from the text of the address.
fn member(found: &Found, commit: &str) -> Option<ObjectId> {
    let id = ObjectId::from_hex(commit.as_bytes()).ok()?;
    found.knows(id).then_some(id)
}

pub(super) fn commit_page(
    roots: &[PathBuf],
    key: &str,
    id: &str,
    oid: &str,
) -> Option<WebCommitPage> {
    let found = find(roots, key, id)?;
    let oid = member(&found, oid)?;
    let parts = record_parts(&found.repo, oid)?;
    let parents = found.repo.find_commit(oid).ok()?;
    let mut record = parts.record;
    record.on_stream = stream_tip(&found)
        .is_some_and(|tip| repo::is_ancestor(&found.repo, oid, tip).unwrap_or(false));
    Some(WebCommitPage {
        record,
        message: parts.message,
        message_cut: parts.message_cut,
        parents: parents
            .parent_ids()
            .map(|parent| parent.to_string())
            .collect(),
        files: parts.files,
    })
}

pub(super) fn commit_diff(
    roots: &[PathBuf],
    key: &str,
    id: &str,
    oid: &str,
    file: usize,
) -> Option<WebDiff> {
    let found = find(roots, key, id)?;
    let oid = member(&found, oid)?;
    record_diff(&found.repo, &found.root, oid, file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_is_the_oldest_tag_that_holds_the_record() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let tree = repo
            .write_object(gix::objs::Tree::empty())
            .unwrap()
            .detach();
        let commit = |seconds: i64, parent: Option<ObjectId>| {
            let who = gix::actor::Signature {
                name: "t".into(),
                email: "t@example.test".into(),
                time: gix::date::Time::new(seconds, 0),
            };
            let commit = gix::objs::Commit {
                tree,
                parents: parent.into_iter().collect(),
                author: who.clone(),
                committer: who,
                encoding: None,
                message: "c".into(),
                extra_headers: Vec::new(),
            };
            repo.write_object(&commit).unwrap().detach()
        };
        let tag = |name: &str, at: ObjectId| {
            let new = gix::refs::transaction::PreviousValue::MustNotExist;
            repo.reference(format!("refs/tags/{name}"), at, new, "tag")
                .unwrap();
        };
        let parent = commit(500, None);
        tag("v0-before-record", parent);
        let record = commit(1_000, Some(parent));
        let later = Instant::now() + BUDGET;
        let found = release(&repo, record, Some(record), later);
        assert_eq!((found.known, found.tag), (true, None));
        let older = commit(2_000, Some(record));
        tag("v2", older);
        let tip = commit(3_000, Some(older));
        // Named to sort first; its commit is the younger one.
        tag("a-later", tip);
        let found = release(&repo, record, Some(tip), later);
        assert_eq!(found.tag.as_deref(), Some("v2"));
        assert!(!release(&repo, tip, Some(record), later).known);
    }
}
