//! The Records of one served repository as a graph, and the page of one Record. A commit is read once: it never
//! changes. The browser names a served repository and a Record; both are looked up in what was read here.
use super::numbers::Numbers;
use super::{snapshot, task_page};
use crate::overview::{self, State, Task, Tool};
use crate::repo;
use crate::task::work;
use gix::bstr::ByteSlice;
use gix::ObjectId;
use std::collections::{BTreeMap, BinaryHeap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use stw_model::web::{
    LabelKind, WebCommit, WebDiff, WebLabel, WebLabelled, WebRecordPage, WebRecordRow,
    WebRecordTask, WebRecords, WebUncommitted,
};

/// Rows of one answer.
const PAGE: usize = 500;
/// A longer history is not read further.
const MOST: usize = 100_000;

/// What the browser asks for.
#[derive(Default)]
pub(super) struct Wanted {
    /// `streams`, `open` (the Streams and the open Tasks; also when absent) or `all`.
    show: Option<String>,
    q: Option<String>,
    /// Unix seconds: from, and before.
    since: Option<i64>,
    until: Option<i64>,
    from: Option<usize>,
    limit: Option<usize>,
}

impl Wanted {
    /// From the query of the address; what is not known or not a number says nothing.
    pub(super) fn parse(query: &str) -> Self {
        let mut wanted = Self::default();
        for (name, value) in form_urlencoded::parse(query.as_bytes()) {
            match name.as_ref() {
                "show" => wanted.show = Some(value.into_owned()),
                "q" => wanted.q = Some(value.into_owned()),
                "since" => wanted.since = value.parse().ok(),
                "until" => wanted.until = value.parse().ok(),
                "from" => wanted.from = value.parse().ok(),
                "limit" => wanted.limit = value.parse().ok(),
                _ => {}
            }
        }
        wanted
    }
}

struct Node {
    parents: Vec<ObjectId>,
    time: i64,
    author: String,
    subject: String,
    tool: Option<Tool>,
}

#[derive(Default)]
struct Graph {
    commits: HashMap<ObjectId, Node>,
    /// The last order and the tips it was made for.
    tips: Vec<ObjectId>,
    order: Arc<Vec<ObjectId>>,
    /// Of the order: the commits that another listed one follows.
    followed: Arc<HashSet<ObjectId>>,
    cut: bool,
    /// The unassigned commits of a checkout, for the head and the youngest Record they were told for.
    own: HashMap<String, (ObjectId, Option<ObjectId>, Vec<ObjectId>)>,
}

impl Graph {
    /// Read what `tips` reach and is not known yet; says how many commits that were.
    fn follow(&mut self, repo: &gix::Repository, tips: &[ObjectId]) -> usize {
        let before = self.commits.len();
        let mut next: Vec<ObjectId> = tips.to_vec();
        while let Some(id) = next.pop() {
            if self.commits.contains_key(&id) {
                continue;
            }
            if self.commits.len() >= MOST {
                self.cut = true;
                break;
            }
            // A missing parent is the border of a shallow clone.
            let Some(node) = node(repo, id) else { continue };
            next.extend(&node.parents);
            self.commits.insert(id, node);
        }
        self.commits.len() - before
    }

    /// Everything `tips` reach: a child before its parents, otherwise the youngest first.
    fn ordered(&mut self, tips: &[ObjectId]) -> Arc<Vec<ObjectId>> {
        if self.tips == tips {
            return self.order.clone();
        }
        let mut children: HashMap<ObjectId, usize> = HashMap::new();
        let mut seen: HashSet<ObjectId> = HashSet::new();
        let mut next: Vec<ObjectId> = tips.to_vec();
        while let Some(id) = next.pop() {
            let Some(node) = self.commits.get(&id) else {
                continue;
            };
            if !seen.insert(id) {
                continue;
            }
            for parent in &node.parents {
                *children.entry(*parent).or_default() += 1;
                next.push(*parent);
            }
        }
        let mut ready: BinaryHeap<(i64, ObjectId)> = (seen.iter())
            .filter(|id| !children.contains_key(*id))
            .map(|id| (self.commits[id].time, *id))
            .collect();
        let mut order = Vec::with_capacity(seen.len());
        while let Some((_, id)) = ready.pop() {
            order.push(id);
            for parent in &self.commits[&id].parents {
                let Some(left) = children.get_mut(parent) else {
                    continue;
                };
                *left -= 1;
                if *left == 0 {
                    if let Some(node) = self.commits.get(parent) {
                        ready.push((node.time, *parent));
                    }
                }
            }
        }
        self.followed = Arc::new(
            (order.iter())
                .flat_map(|id| self.commits[id].parents.iter().copied())
                .collect(),
        );
        self.tips = tips.to_vec();
        self.order = Arc::new(order);
        self.order.clone()
    }

    /// What `tips` reach among the commits read.
    fn reach(&self, tips: impl Iterator<Item = ObjectId>) -> HashSet<ObjectId> {
        let mut found = HashSet::new();
        let mut next: Vec<ObjectId> = tips.collect();
        while let Some(id) = next.pop() {
            let Some(node) = self.commits.get(&id) else {
                continue;
            };
            if found.insert(id) {
                next.extend(&node.parents);
            }
        }
        found
    }
}

fn node(repo: &gix::Repository, id: ObjectId) -> Option<Node> {
    let commit = repo.find_commit(id).ok()?;
    let message = commit.message_raw().ok()?.to_str_lossy();
    Some(Node {
        parents: commit.parent_ids().map(|parent| parent.detach()).collect(),
        time: commit.time().ok()?.seconds,
        author: commit.author().ok()?.name.to_str_lossy().into_owned(),
        subject: message.lines().next().unwrap_or_default().to_owned(),
        tool: Tool::of_message(&message),
    })
}

/// What one look at a repository found besides its commits.
struct Look {
    root: PathBuf,
    name: String,
    repo: gix::Repository,
    tips: Vec<ObjectId>,
    labels: HashMap<ObjectId, Vec<WebLabel>>,
    streams: Vec<WebLabelled>,
    /// Of a Record or an unassigned commit: its Task, and whether it is not assigned yet.
    tasks: HashMap<ObjectId, (Arc<TaskName>, bool)>,
    uncommitted: Vec<WebUncommitted>,
}

struct TaskName {
    id: String,
    short: String,
    title: Option<String>,
    abandoned: bool,
}

impl TaskName {
    fn web(&self) -> WebRecordTask {
        WebRecordTask {
            id: self.id.clone(),
            short: self.short.clone(),
            title: self.title.clone(),
            abandoned: self.abandoned,
        }
    }
}

#[derive(Default)]
pub(super) struct Records {
    known: Mutex<HashMap<PathBuf, Graph>>,
}

impl Records {
    /// Read the repository anew and hand it, with its graph, to `answer`.
    fn with<T>(
        &self,
        roots: &[PathBuf],
        numbers: &Numbers,
        key: &str,
        show: &str,
        answer: impl FnOnce(&Look, &mut Graph, Arc<Vec<ObjectId>>) -> Option<T>,
    ) -> Option<T> {
        let (root, name) = snapshot::served(roots, key)?;
        let mut known = self.known.lock().ok()?;
        let graph = known.entry(root.clone()).or_default();
        let look = look(root, name, numbers, show, graph)?;
        graph.follow(&look.repo, &look.tips);
        let order = graph.ordered(&look.tips);
        answer(&look, graph, order)
    }

    pub(super) fn log(
        &self,
        roots: &[PathBuf],
        numbers: &Numbers,
        key: &str,
        wanted: &Wanted,
    ) -> Option<WebRecords> {
        let show = wanted.show.as_deref().unwrap_or("open");
        self.with(roots, numbers, key, show, |look, graph, order| {
            let q = wanted.q.as_deref().unwrap_or_default().to_lowercase();
            let filtered: Vec<ObjectId>;
            let found: &[ObjectId] =
                if q.is_empty() && wanted.since.is_none() && wanted.until.is_none() {
                    &order
                } else {
                    filtered = (order.iter().copied())
                        .filter(|id| matches(look, &graph.commits[id], *id, wanted, &q))
                        .collect();
                    &filtered
                };
            let from = wanted.from.unwrap_or(0).min(found.len());
            let limit = wanted.limit.unwrap_or(PAGE).min(PAGE);
            let on_stream = graph.reach(
                (look.streams.iter())
                    .filter_map(|stream| ObjectId::from_hex(stream.record.as_bytes()).ok()),
            );
            Some(WebRecords {
                api: "v1".into(),
                repository: key.to_owned(),
                name: look.name.clone(),
                records: found[from..]
                    .iter()
                    .take(limit)
                    .map(|id| {
                        let mut row = row(look, &graph.commits[id], *id);
                        row.on_stream = on_stream.contains(id);
                        row.tip = !graph.followed.contains(id);
                        row
                    })
                    .collect(),
                total: found.len() as u64,
                from: from as u64,
                uncommitted: look.uncommitted.clone(),
                streams: look.streams.clone(),
                cut: graph.cut,
            })
        })
    }

    pub(super) fn page(
        &self,
        roots: &[PathBuf],
        numbers: &Numbers,
        key: &str,
        oid: &str,
    ) -> Option<WebRecordPage> {
        let oid = ObjectId::from_hex(oid.as_bytes()).ok()?;
        self.with(roots, numbers, key, "all", |look, graph, order| {
            if !order.contains(&oid) {
                return None;
            }
            let node = &graph.commits[&oid];
            let parts = task_page::record_parts(&look.repo, oid)?;
            let task = look.tasks.get(&oid);
            Some(WebRecordPage {
                api: "v1".into(),
                repository: key.to_owned(),
                name: look.name.clone(),
                record: parts.record,
                message: parts.message,
                message_cut: parts.message_cut,
                committer: parts.committer,
                patch_id: parts.patch_id,
                parents: node.parents.iter().map(ToString::to_string).collect(),
                children: (order.iter())
                    .filter(|id| graph.commits[*id].parents.contains(&oid))
                    .map(ToString::to_string)
                    .collect(),
                labels: look.labels.get(&oid).cloned().unwrap_or_default(),
                task: task.map(|(task, _)| task.web()),
                unassigned: task.is_some_and(|(_, unassigned)| *unassigned),
                files: parts.files,
            })
        })
    }

    /// Files and lines of one Record that a list has named. The repository is not looked through again for it.
    pub(super) fn numbers(&self, roots: &[PathBuf], key: &str, oid: &str) -> Option<WebCommit> {
        let oid = ObjectId::from_hex(oid.as_bytes()).ok()?;
        let (root, _) = snapshot::served(roots, key)?;
        let named = self
            .known
            .lock()
            .ok()?
            .get(&root)?
            .commits
            .contains_key(&oid);
        named.then_some(())?;
        let repo = repo::open(&root).ok()?;
        task_page::commit(&repo, oid, None, Instant::now() + task_page::BUDGET)
    }

    pub(super) fn diff(
        &self,
        roots: &[PathBuf],
        numbers: &Numbers,
        key: &str,
        oid: &str,
        file: usize,
    ) -> Option<WebDiff> {
        let oid = ObjectId::from_hex(oid.as_bytes()).ok()?;
        self.with(roots, numbers, key, "all", |look, _, order| {
            order.contains(&oid).then_some(())?;
            task_page::record_diff(&look.repo, &look.root, oid, file)
        })
    }
}

fn matches(look: &Look, node: &Node, id: ObjectId, wanted: &Wanted, q: &str) -> bool {
    let within = wanted.since.is_none_or(|from| node.time >= from)
        && wanted.until.is_none_or(|until| node.time < until);
    let task = look.tasks.get(&id).map(|(task, _)| task);
    within
        && (q.is_empty()
            || node.subject.to_lowercase().contains(q)
            || node.author.to_lowercase().contains(q)
            || id.to_string().starts_with(q)
            || task.is_some_and(|task| {
                task.id.to_lowercase().starts_with(q)
                    || (task.title.as_ref()).is_some_and(|title| title.to_lowercase().contains(q))
            }))
}

fn row(look: &Look, node: &Node, id: ObjectId) -> WebRecordRow {
    let task = look.tasks.get(&id);
    WebRecordRow {
        id: id.to_string(),
        parents: node.parents.iter().map(ToString::to_string).collect(),
        subject: node.subject.clone(),
        author: node.author.clone(),
        time: node.time,
        tool: node.tool.map(snapshot::tool),
        labels: look.labels.get(&id).cloned().unwrap_or_default(),
        task: task.map(|(task, _)| task.web()),
        unassigned: task.is_some_and(|(_, unassigned)| *unassigned),
        on_stream: false,
        tip: false,
    }
}

/// Streams, branches, tags, Tasks and their checkouts, as they are now.
fn look(
    root: PathBuf,
    name: String,
    numbers: &Numbers,
    show: &str,
    graph: &mut Graph,
) -> Option<Look> {
    let repo = repo::open(&root).ok()?;
    let found = overview::tasks(&root).ok().flatten();
    let (tasks, registered) = match found {
        Some(found) => (found.tasks, found.streams),
        None => (Vec::new(), Vec::new()),
    };
    let mut labels: HashMap<ObjectId, Vec<WebLabel>> = HashMap::new();
    let mut label = |id: ObjectId, name: String, kind: LabelKind| {
        labels.entry(id).or_default().push(WebLabel { name, kind });
    };
    let mut tips = Vec::new();
    let mut streams = Vec::new();
    if let Ok(head) = repo.head_id() {
        label(head.detach(), "HEAD".into(), LabelKind::Head);
        tips.push(head.detach());
    }
    for (stream, branch) in &registered {
        if let Some(tip) = repo::resolve(&repo, branch) {
            label(tip, stream.clone(), LabelKind::Stream);
            tips.push(tip);
            streams.push(WebLabelled {
                name: stream.clone(),
                record: tip.to_string(),
            });
        }
    }
    let streamed: HashSet<&str> = (registered.iter())
        .map(|(_, branch)| branch.as_str())
        .collect();
    let references = repo.references().ok()?;
    for (prefix, kind) in [
        ("refs/heads/", LabelKind::Branch),
        ("refs/tags/", LabelKind::Tag),
    ] {
        for mut reference in references.prefixed(prefix).ok()?.filter_map(Result::ok) {
            let full = reference.name().as_bstr().to_string();
            if streamed.contains(full.as_str()) {
                continue;
            }
            let Some(commit) = reference
                .peel_to_id()
                .ok()
                .and_then(|id| repo.find_commit(id.detach()).ok())
            else {
                continue;
            };
            label(commit.id, full[prefix.len()..].to_owned(), kind);
            if show == "all" {
                tips.push(commit.id);
            }
        }
    }
    let mut names = BTreeMap::new();
    for (task, short) in tasks.iter().zip(snapshot::shorts(&tasks)) {
        names.insert(
            task.id.clone(),
            Arc::new(TaskName {
                id: task.id.clone(),
                short,
                title: task.title.clone(),
                abandoned: task.state == State::Abandoned,
            }),
        );
    }
    let others = snapshot::records(&tasks);
    let mut of = HashMap::new();
    let mut uncommitted = Vec::new();
    for task in &tasks {
        let name = &names[&task.id];
        for record in &task.history {
            of.insert(*record, (name.clone(), false));
        }
        let open = !matches!(task.state, State::Landed | State::Abandoned);
        let shown = show == "all" || (show == "open" && open);
        if shown {
            tips.extend(task.history.last());
        }
        let Some((head, unassigned)) = checkout(task, &others, graph) else {
            continue;
        };
        if shown {
            tips.push(head);
        }
        let waiting = unassigned.len() as u64;
        for id in unassigned {
            of.entry(id).or_insert((name.clone(), true));
        }
        let files = numbers.get(&root, &task.id).and_then(|work| work.unsaved);
        let files = files.unwrap_or(0);
        if shown && (files > 0 || waiting > 0) {
            uncommitted.push(WebUncommitted {
                task: name.web(),
                head: Some(head.to_string()),
                files,
                unassigned: waiting,
            });
        }
    }
    for found in labels.values_mut() {
        found.sort_by_key(|label| (label.kind as u8, label.name.clone()));
    }
    tips.sort();
    tips.dedup();
    Some(Look {
        root,
        name,
        repo,
        tips,
        labels,
        streams,
        tasks: of,
        uncommitted,
    })
}

/// The head of the Task's checkout and its commits that no Record holds yet.
fn checkout(
    task: &Task,
    others: &HashSet<ObjectId>,
    graph: &mut Graph,
) -> Option<(ObjectId, Vec<ObjectId>)> {
    let repo = repo::open(task.worktree.as_deref()?).ok()?;
    let head = repo.head_id().ok()?.detach();
    let youngest = task.history.last().copied();
    if youngest == Some(head) || (youngest.is_none() && task.base == Some(head)) {
        return Some((head, Vec::new()));
    }
    if let Some((at, record, found)) = graph.own.get(&task.id) {
        if (*at, *record) == (head, youngest) {
            return Some((head, found.clone()));
        }
    }
    let found = task
        .base
        .and_then(|base| work::own(&repo, task, head, base, others).unassigned)
        .unwrap_or_default();
    graph
        .own
        .insert(task.id.clone(), (head, youngest, found.clone()));
    Some((head, found))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(repo: &gix::Repository, seconds: i64, parents: &[ObjectId]) -> ObjectId {
        let who = gix::actor::Signature {
            name: "t".into(),
            email: "t@example.test".into(),
            time: gix::date::Time::new(seconds, 0),
        };
        let tree = repo.write_object(gix::objs::Tree::empty()).unwrap();
        let commit = gix::objs::Commit {
            tree: tree.detach(),
            parents: parents.iter().copied().collect(),
            author: who.clone(),
            committer: who,
            encoding: None,
            message: format!("at {seconds}").into(),
            extra_headers: Vec::new(),
        };
        repo.write_object(&commit).unwrap().detach()
    }

    #[test]
    fn a_child_comes_before_its_parents_and_a_commit_is_read_once() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let root = commit(&repo, 100, &[]);
        // A clock that went back: the child is older than its parent.
        let parent = commit(&repo, 900, &[root]);
        let child = commit(&repo, 200, &[parent]);
        let side = commit(&repo, 500, &[root]);
        let merge = commit(&repo, 1000, &[child, side]);
        let mut graph = Graph::default();
        assert_eq!(graph.follow(&repo, &[merge]), 5);
        assert_eq!(*graph.ordered(&[merge]), [merge, side, child, parent, root]);
        assert_eq!(graph.follow(&repo, &[merge]), 0);
        let next = commit(&repo, 1100, &[merge]);
        assert_eq!(graph.follow(&repo, &[next]), 1);
        assert_eq!(graph.ordered(&[next]).len(), 6);
        // A tip that went away takes what only it reached out of the order.
        assert_eq!(*graph.ordered(&[side]), [side, root]);
    }
}
