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
/// The commits that one answer goes through. The tips are always among them, then the youngest before the older ones,
/// so that the limit only says how far back the list goes.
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
    /// The last order, and the tips and the border of a shallow clone it was made for.
    made_for: Option<(Vec<ObjectId>, Vec<ObjectId>)>,
    order: Arc<Vec<ObjectId>>,
    /// Of the order: the commits that another listed one follows.
    followed: Arc<HashSet<ObjectId>>,
    /// The order stops at the limit.
    cut: bool,
    /// The order stops where commits are not here, as in a shallow clone.
    border: bool,
    /// Another limit than `MOST`.
    most: Option<usize>,
    /// The unassigned commits of a checkout, for the head and the youngest Record they were told for.
    own: HashMap<String, (ObjectId, Option<ObjectId>, Vec<ObjectId>)>,
}

impl Graph {
    /// The time of a commit, which is read unless it is known.
    fn read(&mut self, repo: &gix::Repository, id: ObjectId) -> Option<i64> {
        if let Some(known) = self.commits.get(&id) {
            return Some(known.time);
        }
        let node = node(repo, id)?;
        let time = node.time;
        self.commits.insert(id, node);
        Some(time)
    }

    /// The commits that `tips` reach, as far back as the limit goes. A commit that was read stays known and does not
    /// count against a later answer.
    fn walk(&mut self, repo: &gix::Repository, tips: &[ObjectId]) -> HashSet<ObjectId> {
        let most = self.most.unwrap_or(MOST);
        (self.cut, self.border) = (false, false);
        let mut seen = HashSet::new();
        let mut next = BinaryHeap::new();
        for tip in tips {
            match self.read(repo, *tip) {
                Some(time) if seen.insert(*tip) => next.push((time, *tip)),
                Some(_) => {}
                None => self.border = true,
            }
        }
        while let Some((_, id)) = next.pop() {
            for parent in self.commits[&id].parents.clone() {
                if seen.contains(&parent) {
                    continue;
                }
                if seen.len() >= most {
                    self.cut = true;
                    continue;
                }
                match self.read(repo, parent) {
                    Some(time) => {
                        seen.insert(parent);
                        next.push((time, parent));
                    }
                    None => self.border = true,
                }
            }
        }
        seen
    }

    /// Everything `tips` reach: a child before its parents, otherwise the youngest first.
    fn ordered(&mut self, repo: &gix::Repository, tips: &[ObjectId]) -> Arc<Vec<ObjectId>> {
        let shallow = (repo.shallow_commits().ok().flatten())
            .map(|found| found.iter().copied().collect())
            .unwrap_or_default();
        let made_for = Some((tips.to_vec(), shallow));
        if self.made_for == made_for {
            return self.order.clone();
        }
        let seen = self.walk(repo, tips);
        let mut children: HashMap<ObjectId, usize> = HashMap::new();
        for id in &seen {
            for parent in &self.commits[id].parents {
                if seen.contains(parent) {
                    *children.entry(*parent).or_default() += 1;
                }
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
                    ready.push((self.commits[parent].time, *parent));
                }
            }
        }
        self.followed = Arc::new(
            (order.iter())
                .flat_map(|id| self.commits[id].parents.iter().copied())
                .collect(),
        );
        self.made_for = made_for;
        self.order = Arc::new(order);
        self.order.clone()
    }

    /// What `tips` reach among the commits read, and whether that is all they reach: past the limit it may not be.
    fn reach(&self, tips: impl Iterator<Item = ObjectId>) -> (HashSet<ObjectId>, bool) {
        let mut found = HashSet::new();
        let mut complete = true;
        let mut next: Vec<ObjectId> = tips.collect();
        while let Some(id) = next.pop() {
            let Some(node) = self.commits.get(&id) else {
                // Below a shallow border there is nothing that could be listed.
                complete &= !self.cut;
                continue;
            };
            if found.insert(id) {
                next.extend(&node.parents);
            }
        }
        (found, complete)
    }

    /// Of a commit of the order: whether a Stream with one of these `heads` holds it, where that is known.
    fn on_stream(&self, heads: &HashSet<ObjectId>) -> impl Fn(&ObjectId) -> Option<bool> {
        let (reached, complete) = self.reach(heads.iter().copied());
        // Off the Streams is proven for a commit only if it follows every head that did not read to its end.
        let later = if complete {
            HashSet::new()
        } else {
            let open: Vec<ObjectId> = (heads.iter().copied())
                .filter(|head| !self.reach(std::iter::once(*head)).1)
                .collect();
            self.after_all(&open)
        };
        move |id| {
            if reached.contains(id) {
                Some(true)
            } else {
                (complete || later.contains(id)).then_some(false)
            }
        }
    }

    /// Of the order: the commits that follow every one of `tips`, which can therefore not be among what any of them
    /// reaches. None where the tips are more than can be told apart at once.
    fn after_all(&self, tips: &[ObjectId]) -> HashSet<ObjectId> {
        if tips.len() > 64 {
            return HashSet::new();
        }
        let every = u64::MAX >> (64 - tips.len().max(1));
        // Per commit, one bit for each tip that it follows.
        let mut follows: HashMap<ObjectId, u64> = HashMap::new();
        for id in self.order.iter().rev() {
            let bits = (self.commits[id].parents.iter()).fold(0, |bits, parent| {
                let own = tips.iter().position(|tip| tip == parent);
                bits | own.map_or(0, |at| 1 << at) | follows.get(parent).copied().unwrap_or(0)
            });
            if bits != 0 {
                follows.insert(*id, bits);
            }
        }
        (follows.into_iter())
            .filter_map(|(id, bits)| (bits == every).then_some(id))
            .collect()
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
    /// Why Tasks are missing here, in the words of the overview.
    problem: Option<&'static str>,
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

/// Where HEAD, the branches and the tags of the served repositories are, and what a shallow clone leaves out. The
/// overview does not tell all of it, and the Records change with it.
pub(super) fn tips(roots: &[PathBuf]) -> Vec<String> {
    let mut found = Vec::new();
    for repo in roots.iter().filter_map(|root| repo::open(root).ok()) {
        found.extend(repo.head_id().ok().map(|id| id.to_string()));
        found.extend(
            (repo.shallow_commits().ok().flatten().iter())
                .flat_map(|shallow| shallow.iter().map(ToString::to_string)),
        );
        let Ok(references) = repo.references() else {
            continue;
        };
        for prefix in ["refs/heads/", "refs/tags/"] {
            let Ok(under) = references.prefixed(prefix) else {
                continue;
            };
            found.extend(under.filter_map(Result::ok).map(|reference| {
                let target = reference.target();
                let at = (target.try_id()).map(|id| id.to_owned().to_string());
                format!("{} {}", reference.name().as_bstr(), at.unwrap_or_default())
            }));
        }
    }
    found
}

/// A served repository at one of its Records.
pub(super) struct Stand {
    pub repo: gix::Repository,
    pub name: String,
    pub streams: Vec<WebLabelled>,
    pub record: Option<ObjectId>,
    tasks: HashMap<ObjectId, (Arc<TaskName>, bool)>,
}

impl Stand {
    /// The Task of a Record, as the list of Records names it.
    pub(super) fn task(&self, record: &ObjectId) -> Option<WebRecordTask> {
        self.tasks.get(record).map(|(task, _)| task.web())
    }
}

#[derive(Default)]
pub(super) struct Records {
    known: Mutex<HashMap<PathBuf, Graph>>,
}

impl Records {
    /// Read the repository anew and hand it, with its graph, to `answer`. What `answer` takes from them it can go on
    /// with once the graphs of all repositories are free again.
    fn with<T>(
        &self,
        roots: &[PathBuf],
        numbers: &Numbers,
        key: &str,
        show: &str,
        answer: impl FnOnce(&Look, &mut Graph, Arc<Vec<ObjectId>>) -> Option<T>,
    ) -> Option<(Look, T)> {
        let (root, name) = snapshot::served(roots, key)?;
        let mut known = self.known.lock().ok()?;
        let graph = known.entry(root.clone()).or_default();
        let look = look(root, name, numbers, show, graph)?;
        let order = graph.ordered(&look.repo, &look.tips);
        let found = answer(&look, graph, order)?;
        Some((look, found))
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
            let heads: HashSet<ObjectId> = (look.streams.iter())
                .filter_map(|stream| ObjectId::from_hex(stream.record.as_bytes()).ok())
                .collect();
            let on_stream = graph.on_stream(&heads);
            Some(WebRecords {
                api: "v1".into(),
                repository: key.to_owned(),
                name: look.name.clone(),
                records: found[from..]
                    .iter()
                    .take(limit)
                    .map(|id| {
                        let mut row = row(look, &graph.commits[id], *id);
                        row.on_stream = on_stream(id);
                        row.tip = !graph.followed.contains(id);
                        row
                    })
                    .collect(),
                total: found.len() as u64,
                from: from as u64,
                uncommitted: look.uncommitted.clone(),
                streams: look.streams.clone(),
                cut: graph.cut,
                shallow: graph.border,
                problem: look.problem.map(str::to_owned),
            })
        })
        .map(|(_, found)| found)
    }

    pub(super) fn page(
        &self,
        roots: &[PathBuf],
        numbers: &Numbers,
        key: &str,
        oid: &str,
    ) -> Option<WebRecordPage> {
        let oid = ObjectId::from_hex(oid.as_bytes()).ok()?;
        let (look, (parents, children)) =
            self.with(roots, numbers, key, "all", |_, graph, order| {
                order.contains(&oid).then_some(())?;
                let children: Vec<String> = (order.iter())
                    .filter(|id| graph.commits[*id].parents.contains(&oid))
                    .map(ToString::to_string)
                    .collect();
                let parents = &graph.commits[&oid].parents;
                Some((parents.iter().map(ToString::to_string).collect(), children))
            })?;
        // The files are read with the graphs free: a large Record keeps only its own request waiting.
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
            parents,
            children,
            labels: look.labels.get(&oid).cloned().unwrap_or_default(),
            task: task.map(|(task, _)| task.web()),
            unassigned: task.is_some_and(|(_, unassigned)| *unassigned),
            files: parts.files,
        })
    }

    /// The repository and the Record whose files are asked for: `at`, which the list of all Records must hold, or
    /// without it HEAD. `None` in the inner value for a repository without a Record.
    pub(super) fn stand(
        &self,
        roots: &[PathBuf],
        numbers: &Numbers,
        key: &str,
        at: Option<&str>,
    ) -> Option<Stand> {
        let wanted = match at {
            Some(text) => Some(ObjectId::from_hex(text.as_bytes()).ok()?),
            None => None,
        };
        let (look, record) =
            self.with(roots, numbers, key, "all", |look, _, order| match wanted {
                Some(id) => order.contains(&id).then_some(Some(id)),
                None => Some(look.repo.head_id().ok().map(|id| id.detach())),
            })?;
        Some(Stand {
            repo: look.repo,
            name: look.name,
            streams: look.streams,
            record,
            tasks: look.tasks,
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
        let (look, ()) = self.with(roots, numbers, key, "all", |_, _, order| {
            order.contains(&oid).then_some(())
        })?;
        task_page::record_diff(&look.repo, &look.root, oid, file)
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
        on_stream: None,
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
    let (tasks, registered, mut problem) = match overview::tasks(&root) {
        Ok(Some(found)) => (found.tasks, found.streams, None),
        Ok(None) => (Vec::new(), Vec::new(), None),
        Err(_) => (Vec::new(), Vec::new(), Some("cannot read the Tasks")),
    };
    if tasks.iter().any(|task| task.title.is_none()) {
        problem = Some("cannot read some Tasks");
    }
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
        // Nothing is said before the first count; a checkout that cannot be counted is named.
        let files = match numbers.get(&root, &task.id) {
            Some(work) => work.unsaved,
            None => Some(0),
        };
        if shown && (files != Some(0) || waiting > 0) {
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
        problem,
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
        assert_eq!(
            *graph.ordered(&repo, &[merge]),
            [merge, side, child, parent, root]
        );
        assert_eq!(graph.commits.len(), 5);
        let next = commit(&repo, 1100, &[merge]);
        assert_eq!(graph.ordered(&repo, &[next]).len(), 6);
        assert_eq!(graph.commits.len(), 6);
        // A tip that went away takes what only it reached out of the order.
        assert_eq!(*graph.ordered(&repo, &[side]), [side, root]);
        assert!(!graph.cut && !graph.border);
    }

    #[test]
    fn the_limit_says_how_far_back_and_never_leaves_out_a_tip() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let mut main = vec![commit(&repo, 100, &[])];
        for at in 1..6 {
            main.push(commit(&repo, 100 + at, &[main[main.len() - 1]]));
        }
        // An open Task that is older than everything the limit would reach.
        let task = commit(&repo, 50, &[main[0]]);
        let mut graph = Graph {
            most: Some(3),
            ..Graph::default()
        };
        assert_eq!(
            *graph.ordered(&repo, &[main[5], task]),
            [main[5], main[4], task]
        );
        assert!(graph.cut);
        // Tips alone past the limit are all listed.
        graph.most = Some(1);
        graph.made_for = None;
        assert_eq!(*graph.ordered(&repo, &[main[5], task]), [main[5], task]);
        graph.most = Some(3);
        // A new commit after the limit was reached is the first row, not the end of the list.
        let next = commit(&repo, 200, &[main[5]]);
        assert_eq!(*graph.ordered(&repo, &[next, task]), [next, main[5], task]);
    }

    #[test]
    fn a_commit_that_is_not_here_is_a_border_until_it_arrives() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let other = tempfile::tempdir().unwrap();
        let there = gix::init(other.path()).unwrap();
        let old = commit(&there, 100, &[]);
        let young = commit(&repo, 200, &[old]);
        let mut graph = Graph::default();
        assert_eq!(*graph.ordered(&repo, &[young]), [young]);
        assert!(graph.border);
        // The clone is made whole: its border changes, so the order is made again.
        assert_eq!(commit(&repo, 100, &[]), old);
        std::fs::write(repo.git_dir().join("shallow"), format!("{young}\n")).unwrap();
        assert_eq!(*graph.ordered(&repo, &[young]), [young, old]);
        assert!(!graph.border);
    }

    #[test]
    fn a_list_that_stops_at_the_limit_says_so() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let root = commit(&repo, 100, &[]);
        let tip = commit(&repo, 200, &[root]);
        std::fs::write(repo.git_dir().join("refs/heads/main"), format!("{tip}\n")).unwrap();
        let path = temp.path().canonicalize().unwrap();
        let numbers = Numbers::new(tokio::sync::watch::channel(0).0);
        let key = snapshot::repository(&path, "one".into(), &numbers).key;
        let records = Records::default();
        let graph = Graph {
            most: Some(1),
            ..Graph::default()
        };
        records.known.lock().unwrap().insert(path.clone(), graph);
        let found = records
            .log(&[path], &numbers, &key, &Wanted::default())
            .unwrap();
        assert_eq!((found.total, found.cut, found.shallow), (1, true, false));
    }

    #[test]
    fn past_the_limit_a_record_is_not_said_to_be_off_the_stream_without_proof() {
        let temp = tempfile::tempdir().unwrap();
        let repo = gix::init(temp.path()).unwrap();
        let mut main = vec![commit(&repo, 100, &[])];
        for at in 1..6 {
            main.push(commit(&repo, 100 + at, &[main[main.len() - 1]]));
        }
        let ahead = commit(&repo, 200, &[main[5]]);
        let beside = commit(&repo, 90, &[main[0]]);
        // A tag on the Stream, deeper than the limit lets the walk go.
        let tips = [main[5], ahead, main[1], beside];
        let heads = HashSet::from([main[5]]);
        let mut graph = Graph {
            most: Some(5),
            ..Graph::default()
        };
        graph.ordered(&repo, &tips);
        assert!(graph.cut);
        let on = graph.on_stream(&heads);
        assert_eq!(on(&main[5]), Some(true));
        assert_eq!(on(&ahead), Some(false));
        assert_eq!(on(&main[1]), None);
        assert_eq!(on(&beside), None);
        // A second Stream that is not read to its end: following the first one alone proves nothing.
        let on = graph.on_stream(&HashSet::from([main[5], beside]));
        assert_eq!((on(&ahead), on(&beside)), (None, Some(true)));
        // With the whole Stream read, what it does not hold is known to be off it.
        graph.most = None;
        graph.made_for = None;
        graph.ordered(&repo, &tips);
        let on = graph.on_stream(&heads);
        assert_eq!((on(&main[1]), on(&beside)), (Some(true), Some(false)));
    }
}
