//! Rules of file tracking. This module knows no storage names, no command line and prints nothing;
//! `tests/record_boundary.rs` compiles it on its own to keep it that way.

/// What the user asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Add,
    Forget,
    /// `after`: the file is already gone and the removal is only registered.
    Remove {
        after: bool,
    },
}

/// How a path is tracked for the next record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tracked {
    No,
    /// Only the wish to track it is stored; the contents are read at commit.
    Intent,
    /// Tracked with the contents of the last record.
    Clean,
    /// Contents that no record holds are stored for the path.
    Staged,
    Unresolved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Disk {
    Missing,
    File,
    Folder,
}

/// What the storage knows about one path.
#[derive(Clone, Debug)]
pub(crate) struct File {
    pub(crate) path: String,
    /// The last record holds the path.
    pub(crate) recorded: bool,
    pub(crate) tracked: Tracked,
    pub(crate) disk: Disk,
    pub(crate) ignored: bool,
    /// The worktree differs from what is tracked.
    pub(crate) edited: bool,
}

/// One change of the storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Track a new path, contents later.
    Intent,
    /// Track a recorded path again.
    Restore,
    /// Stop tracking and keep the file.
    Untrack,
    /// Stop tracking and delete the file.
    Delete,
}

/// Why a path cannot take the action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Blocked {
    Unresolved,
    Folder,
    /// Neither a file, nor tracked, nor recorded.
    Absent,
    Missing,
    Present,
    Ignored,
    NotTracked,
    Staged,
    Edited,
    OnlyAdded,
}

pub(crate) trait FileStore {
    type Error;
    fn inspect(&mut self, paths: &[String]) -> Result<Vec<File>, Self::Error>;
    fn apply(&mut self, step: Step, paths: &[String]) -> Result<(), Self::Error>;
}

#[derive(Debug)]
pub(crate) enum Failure<E> {
    /// Nothing was written.
    Blocked(Blocked, String),
    Store(E),
}

/// The planned step of every path, in the order given; `None`: nothing to do.
pub(crate) type Plan = Vec<(String, Option<Step>)>;

fn step(action: Action, file: &File) -> Result<Option<Step>, Blocked> {
    use Tracked::{Clean, Intent, No, Staged, Unresolved};
    if file.tracked == Unresolved {
        return Err(Blocked::Unresolved);
    }
    if file.disk == Disk::Folder {
        return Err(Blocked::Folder);
    }
    let missing = file.disk == Disk::Missing;
    if missing && file.tracked == No && !file.recorded {
        return Err(Blocked::Absent);
    }
    match action {
        Action::Add => match file.tracked {
            _ if missing => Err(Blocked::Missing),
            No if file.recorded => Ok(Some(Step::Restore)),
            No if file.ignored => Err(Blocked::Ignored),
            No => Ok(Some(Step::Intent)),
            _ => Ok(None),
        },
        Action::Forget => match file.tracked {
            _ if missing => Err(Blocked::Missing),
            No if file.recorded => Ok(None),
            No => Err(Blocked::NotTracked),
            Staged if file.edited => Err(Blocked::Staged),
            _ => Ok(Some(Step::Untrack)),
        },
        Action::Remove { after } => {
            if after && !missing {
                return Err(Blocked::Present);
            }
            if !after && missing {
                return Err(Blocked::Missing);
            }
            match file.tracked {
                No if file.recorded && missing => Ok(None),
                No => Err(Blocked::NotTracked),
                Intent if missing => Ok(Some(Step::Untrack)),
                Intent => Err(Blocked::OnlyAdded),
                Staged => Err(Blocked::Staged),
                Clean if missing => Ok(Some(Step::Untrack)),
                Clean if file.edited => Err(Blocked::Edited),
                Clean => Ok(Some(Step::Delete)),
                Unresolved => Err(Blocked::Unresolved),
            }
        }
    }
}

/// Decide every path before the first write, then write.
pub(crate) fn run<S: FileStore>(
    store: &mut S,
    action: Action,
    paths: &[String],
    dry_run: bool,
) -> Result<Plan, Failure<S::Error>> {
    let files = store.inspect(paths).map_err(Failure::Store)?;
    let mut plan = Plan::new();
    for file in &files {
        let step = step(action, file).map_err(|why| Failure::Blocked(why, file.path.clone()))?;
        if !plan.iter().any(|(path, _)| *path == file.path) {
            plan.push((file.path.clone(), step));
        }
    }
    if dry_run {
        return Ok(plan);
    }
    for wanted in [Step::Intent, Step::Restore, Step::Untrack, Step::Delete] {
        let paths: Vec<String> = plan
            .iter()
            .filter(|(_, step)| *step == Some(wanted))
            .map(|(path, _)| path.clone())
            .collect();
        if !paths.is_empty() {
            store.apply(wanted, &paths).map_err(Failure::Store)?;
        }
    }
    Ok(plan)
}
