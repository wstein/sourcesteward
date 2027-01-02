//! What a long-running reader keeps about finished Tasks between two looks: which commits the metadata and each
//! Stream reach, and what was already verified. All of it is named by object IDs, so a changed object is read and
//! verified again; a tip that does not lead back to the one seen starts over.
use crate::task::domain::Tool;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

/// The commits reachable from a tip.
#[derive(Default)]
pub(super) struct Reach {
    tip: Option<gix::ObjectId>,
    /// A commit was missing: the next look walks everything again, it may be back.
    gapped: bool,
    pub commits: HashSet<gix::ObjectId>,
}

impl Reach {
    /// Whether the tip is followed to every end, so that a commit not found is not reached.
    pub fn complete(&self) -> bool {
        self.tip.is_some() && !self.gapped
    }

    /// Follow the tip. Returns how many commits were read, and whether what was known had to be given up.
    /// `border` names the commits of a shallow clone, whose parents are not meant to be there.
    pub fn follow(
        &mut self,
        repo: &gix::Repository,
        tip: gix::ObjectId,
        border: &HashSet<gix::ObjectId>,
    ) -> (usize, bool) {
        if self.gapped {
            *self = Self::default();
        }
        if self.tip == Some(tip) {
            return (0, false);
        }
        let mut found = HashSet::new();
        let mut met = false;
        let mut next = vec![tip];
        while let Some(id) = next.pop() {
            met |= self.tip == Some(id);
            if self.commits.contains(&id) || found.contains(&id) {
                continue;
            }
            // A commit that is not there reaches nothing.
            let Ok(commit) = repo.find_commit(id) else {
                self.gapped = true;
                continue;
            };
            found.insert(id);
            if !border.contains(&id) {
                next.extend(commit.parent_ids().map(|parent| parent.detach()));
            }
        }
        if met || self.commits.is_empty() {
            self.tip = Some(tip);
            let read = found.len();
            self.commits.extend(found);
            return (read, false);
        }
        *self = Self::default();
        (self.follow(repo, tip, border).0, true)
    }
}

/// The objects a verification read, apart from the Records themselves.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct Inputs {
    pub task: Option<gix::ObjectId>,
    pub finished: Option<gix::ObjectId>,
    pub revisions: Option<gix::ObjectId>,
    /// Layout, repository and Streams.
    pub registry: [Option<gix::ObjectId>; 3],
}

#[derive(Default)]
pub(super) struct Proofs {
    border: Option<Vec<u8>>,
    pub shallow: HashSet<gix::ObjectId>,
    pub state: Reach,
    /// By branch of the Stream.
    pub streams: HashMap<String, Reach>,
    /// Who finished a Task and when, for the objects that said so.
    pub finished: HashMap<String, (Inputs, String, i64)>,
    /// What the Records of a Task file say: the time of the youngest and the tool.
    pub records: HashMap<gix::ObjectId, (Option<i64>, Option<Tool>)>,
    /// The time and the parents of the commits walked below the bases of open Tasks.
    pub below: HashMap<gix::ObjectId, (i64, Vec<gix::ObjectId>)>,
    /// Who wrote those commits and the Records that are looked for there.
    pub authors: HashMap<gix::ObjectId, Option<crate::task::work::Author>>,
    /// The Task found below a base for a Task, for the Records with this fingerprint: the page asks again and again.
    pub nearest: (u64, HashMap<(gix::ObjectId, String), Option<String>>),
}

/// Per repository, keyed by its Git directory.
static KNOWN: LazyLock<Mutex<HashMap<PathBuf, Proofs>>> = LazyLock::new(Mutex::default);

/// Run `read` with what is known about this repository.
pub(super) fn with<T>(repo: &gix::Repository, read: impl FnOnce(&mut Proofs) -> T) -> T {
    let mut known = KNOWN.lock().unwrap_or_else(|broken| broken.into_inner());
    // Linked checkouts can spell the shared Git directory through `worktrees/../..`.
    // Key the proof by the same directory regardless of which checkout opened it.
    let common = repo
        .common_dir()
        .canonicalize()
        .unwrap_or_else(|_| repo.common_dir().to_owned());
    let known = known.entry(common).or_default();
    let border = std::fs::read(repo.common_dir().join("shallow")).ok();
    // Replaced history changes what a commit reaches without changing its ID: nothing is kept then.
    let replaced = repo.references().map_or(true, |refs| {
        refs.prefixed("refs/replace/")
            .map_or(true, |mut refs| refs.next().is_some())
    });
    if replaced || known.border != border {
        let shallow = (border.iter())
            .flat_map(|text| text.split(|byte| *byte == b'\n'))
            .filter_map(|line| gix::ObjectId::from_hex(line).ok())
            .collect();
        *known = Proofs {
            border,
            shallow,
            ..Proofs::default()
        };
    }
    read(known)
}

/// Whether every object below this folder is still there.
pub(super) fn intact(repo: &gix::Repository, folder: gix::ObjectId) -> bool {
    let Ok(Ok(tree)) = repo.find_object(folder).map(|found| found.try_into_tree()) else {
        return false;
    };
    let whole = tree.iter().all(|entry| {
        entry.is_ok_and(|entry| {
            if entry.mode().is_tree() {
                intact(repo, entry.object_id())
            } else {
                repo.find_header(entry.object_id()).is_ok()
            }
        })
    });
    whole
}
