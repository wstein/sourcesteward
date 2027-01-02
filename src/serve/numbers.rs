//! Files and lines of the Tasks, read behind the answers: one slow repository holds up neither the page nor the
//! others.
use crate::overview::{self, Work};
use crate::task::domain::State;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Not read again sooner than this, and no repository is given longer than the budget.
const FRESH: Duration = Duration::from_secs(4);
const BUDGET: Duration = Duration::from_secs(10);
/// How many counts of ended Tasks are kept.
const ENDED: usize = 10_000;

/// One Task to read.
pub(super) struct Job {
    pub dir: PathBuf,
    pub checkout: bool,
    pub task: overview::Task,
    /// The Records of all Tasks of the repository.
    pub others: Arc<HashSet<gix::ObjectId>>,
}

#[derive(Default)]
struct Known {
    /// Per repository folder and Task, with whether the Task was finished when they were read.
    work: HashMap<(PathBuf, String), (Work, bool)>,
    /// Of ended Tasks, per repository folder, base and youngest Record: those never change.
    ended: HashMap<(PathBuf, gix::ObjectId, gix::ObjectId), Work>,
    reading: HashSet<PathBuf>,
    read: HashMap<PathBuf, Instant>,
}

impl Known {
    /// Whether the numbers shown for the Task changed.
    fn keep(&mut self, root: &Path, task: &overview::Task, found: Work, deadline: Instant) -> bool {
        let at = (root.to_owned(), task.id.clone());
        let finished = task.state == State::Finished;
        let before = self.work.get(&at).copied();
        let late = Instant::now() >= deadline;
        let same = before.and_then(|(work, then)| (then == finished).then_some(work));
        let shown = (crate::task::work::settle(same, found, late), finished);
        self.work.insert(at, shown);
        before != Some(shown)
    }
}

#[derive(Clone)]
pub(super) struct Numbers {
    known: Arc<Mutex<Known>>,
    changed: watch::Sender<u64>,
}

impl Numbers {
    pub(super) fn new(changed: watch::Sender<u64>) -> Self {
        Self {
            known: Arc::default(),
            changed,
        }
    }

    pub(super) fn get(&self, root: &PathBuf, id: &str) -> Option<Work> {
        let known = self.known.lock().ok()?;
        let at = (root.clone(), id.to_owned());
        known.work.get(&at).map(|(work, _)| *work)
    }

    /// The numbers of a Task as it is now. Those read before it was finished count as not read: they prove nothing
    /// about its copies.
    pub(super) fn of(&self, root: &Path, task: &overview::Task) -> Option<Work> {
        let known = self.known.lock().ok()?;
        let (work, finished) = *known.work.get(&(root.to_owned(), task.id.clone()))?;
        (finished || task.state != State::Finished).then_some(work)
    }

    /// A number read on the spot, for the page of one Task.
    pub(super) fn put(&self, root: &Path, task: &overview::Task, work: Work, deadline: Instant) {
        if let Ok(mut known) = self.known.lock() {
            known.keep(root, task, work, deadline);
        }
    }

    /// The numbers of an ended Task, counted once; a count the deadline cut short is made again.
    pub(super) fn ended(
        &self,
        root: &Path,
        task: &overview::Task,
        others: &HashSet<gix::ObjectId>,
    ) -> Option<Work> {
        let (Some(base), Some(recorded)) = (task.base, task.recorded) else {
            // Never started: it has changed nothing, and there is nothing to keep.
            return Some(overview::work(root, false, task, others, Instant::now()));
        };
        let at = (root.to_owned(), base, recorded);
        if let Some(found) = self.known.lock().ok()?.ended.get(&at) {
            return Some(*found);
        }
        let deadline = Instant::now() + BUDGET;
        let found = overview::work(root, false, task, others, deadline);
        // Nothing read at all, as with a missing object: the object may come back, so it is asked for again.
        if Instant::now() < deadline && found != Work::default() {
            let mut known = self.known.lock().ok()?;
            if known.ended.len() >= ENDED {
                known.ended.clear();
            }
            known.ended.insert(at, found);
        }
        Some(found)
    }

    /// Read the Tasks of one repository on a thread of their own; says so when a number changed.
    pub(super) fn refresh(&self, root: &PathBuf, jobs: Vec<Job>) {
        let Ok(mut known) = self.known.lock() else {
            return;
        };
        let fresh = known.read.get(root).is_some_and(|at| at.elapsed() < FRESH);
        if jobs.is_empty() || fresh || !known.reading.insert(root.clone()) {
            return;
        }
        drop(known);
        let (this, root) = (self.clone(), root.clone());
        std::thread::spawn(move || {
            let deadline = Instant::now() + BUDGET;
            for job in jobs {
                let found =
                    overview::work(&job.dir, job.checkout, &job.task, &job.others, deadline);
                let Ok(mut known) = this.known.lock() else {
                    return;
                };
                if known.keep(&root, &job.task, found, deadline) {
                    drop(known);
                    this.changed.send_modify(|n| *n += 1);
                }
            }
            if let Ok(mut known) = this.known.lock() {
                known.reading.remove(&root);
                known.read.insert(root, Instant::now());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_storage::store::read::copy_observation_tests::finished_for_test;

    #[test]
    fn numbers_read_before_a_task_was_finished_count_as_not_read() {
        let numbers = Numbers::new(watch::Sender::new(0));
        let root = PathBuf::from("repository");
        let finished = finished_for_test();
        let mut open = finished.clone();
        open.state = State::Active;
        let work = Work {
            files: Some(1),
            ..Work::default()
        };
        let later = Instant::now() + BUDGET;
        numbers.put(&root, &open, work, later);
        assert_eq!(numbers.of(&root, &open), Some(work));
        assert_eq!(numbers.of(&root, &finished), None);
        let unread = overview::phase_for(&finished, numbers.of(&root, &finished));
        assert_eq!(unread, overview::Phase::Unread);
        // Once read as finished they count, and the page is told although the counts are the same.
        assert!(numbers
            .known
            .lock()
            .unwrap()
            .keep(&root, &finished, work, later));
        assert_eq!(numbers.of(&root, &finished), Some(work));
    }
}
