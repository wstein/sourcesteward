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
    /// A folder or a link took the place of a tracked file, or of a folder above it.
    Replaced,
    /// A submodule: a record can take it, the file commands cannot.
    Module,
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
    /// Every path that differs from the last record or from what is tracked, and the `named` ones.
    fn changes(&mut self, named: &[String]) -> Result<Vec<File>, Self::Error>;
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
    if matches!(file.disk, Disk::Folder | Disk::Module) {
        return Err(Blocked::Folder);
    }
    let missing = matches!(file.disk, Disk::Missing | Disk::Replaced);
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

/// Why no record can be made of the worktree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unready {
    Unresolved,
    Untracked,
    Missing,
    Staged,
    NotTracked,
    Folder,
    Nothing,
    Changed,
}

/// The kind of Record operation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Commit,
    Amend,
    Reword,
}

/// What a new record is asked to take.
#[derive(Debug, Default)]
pub(crate) struct Request {
    /// Only these paths; empty: every tracked change.
    pub(crate) named: Vec<String>,
    /// Only parts of files: the paths of the chosen hunks.
    pub(crate) hunks: Option<Vec<String>>,
    /// Leave untracked files out instead of refusing them.
    pub(crate) tracked: bool,
    pub(crate) mode: Mode,
    pub(crate) dry_run: bool,
    /// The sum of the plan the user has seen.
    pub(crate) expected: Option<String>,
}

pub(crate) trait RecordStore: FileStore {
    /// A record that is put together and not yet written; dropping it writes nothing.
    type Prepared;
    type Receipt;
    /// The sum over everything a record of these paths would take.
    fn plan_sum(&mut self, paths: &[String]) -> Result<String, Self::Error>;
    fn prepare(&mut self, paths: &[String]) -> Result<Self::Prepared, Self::Error>;
    /// Whether the prepared record takes nothing but `paths`, and what they hold now.
    /// Whether the record an amend would replace has this message already.
    fn says_the_same(&mut self) -> Result<bool, Self::Error>;
    fn holds(&mut self, prepared: &Self::Prepared, paths: &[String]) -> Result<bool, Self::Error>;
    fn write(&mut self, prepared: Self::Prepared) -> Result<Self::Receipt, Self::Error>;
}

#[derive(Debug)]
pub(crate) enum Recorded<R> {
    Planned {
        paths: Vec<String>,
        sum: String,
    },
    /// An amend without a difference: nothing was written.
    Unchanged,
    Written(R),
}

#[derive(Debug)]
pub(crate) enum NoRecord<E> {
    /// Nothing was written.
    Unready(Unready, Vec<String>),
    Store(E),
}

enum Change {
    Take,
    Same,
    Missing,
    Untracked,
    Staged,
    Unknown,
}

fn change(file: &File) -> Change {
    match file.tracked {
        // tracking was stopped or the removal is staged: the file may stay
        Tracked::No if file.recorded => Change::Take,
        Tracked::No if file.disk == Disk::Missing || file.ignored => Change::Unknown,
        Tracked::No => Change::Untracked,
        Tracked::Staged if file.edited => Change::Staged,
        // the file is gone and something else stands there: what stands there is not taken with it
        _ if file.disk == Disk::Replaced && file.recorded => Change::Take,
        _ if matches!(file.disk, Disk::Missing | Disk::Replaced) => Change::Missing,
        Tracked::Intent | Tracked::Staged => Change::Take,
        _ if file.edited => Change::Take,
        _ => Change::Same,
    }
}

/// The paths whose contents or removal the next record takes.
fn select(files: &[File], request: &Request) -> Result<Vec<String>, (Unready, Vec<String>)> {
    let all = |wanted: fn(&File) -> bool| -> Vec<String> {
        files
            .iter()
            .filter(|f| wanted(f))
            .map(|f| f.path.clone())
            .collect()
    };
    let refuse = |why, paths: Vec<String>| match paths.is_empty() {
        true => Ok(()),
        false => Err((why, paths)),
    };
    refuse(
        Unready::Unresolved,
        all(|f| f.tracked == Tracked::Unresolved),
    )?;
    let plain = request.named.is_empty() && request.hunks.is_none();
    if plain && !request.tracked {
        refuse(
            Unready::Untracked,
            all(|f| matches!(change(f), Change::Untracked)),
        )?;
    }
    if plain {
        refuse(
            Unready::Missing,
            all(|f| matches!(change(f), Change::Missing)),
        )?;
    }
    refuse(
        Unready::Staged,
        all(|f| matches!(change(f), Change::Staged)),
    )?;
    if let Some(paths) = &request.hunks {
        return Ok(paths.clone());
    }
    let mut taken = Vec::new();
    for file in files {
        if !plain && !request.named.contains(&file.path) {
            continue;
        }
        match change(file) {
            // a named missing file: its removal is acknowledged
            Change::Take | Change::Missing => taken.push(file.path.clone()),
            _ if plain => {}
            Change::Same => {}
            _ if file.disk == Disk::Folder => {
                return Err((Unready::Folder, vec![file.path.clone()]))
            }
            _ => return Err((Unready::NotTracked, vec![file.path.clone()])),
        }
    }
    Ok(taken)
}

/// The same path selection for a read-only status and the actual commit.
pub(crate) fn selected(
    files: &[File],
    request: &Request,
) -> Result<Vec<String>, (Unready, Vec<String>)> {
    let paths = select(files, request)?;
    if paths.is_empty() && request.mode == Mode::Commit {
        return Err((Unready::Nothing, paths));
    }
    Ok(paths)
}

/// Plan the record, compare it with the plan the user has seen, and write it.
pub(crate) fn commit<S: RecordStore>(
    store: &mut S,
    request: &Request,
) -> Result<Recorded<S::Receipt>, NoRecord<S::Error>> {
    let named = request.hunks.as_ref().unwrap_or(&request.named);
    let (files, paths) = if request.mode == Mode::Reword {
        (Vec::new(), Vec::new())
    } else {
        let files = store.changes(named).map_err(NoRecord::Store)?;
        let paths =
            selected(&files, request).map_err(|(why, paths)| NoRecord::Unready(why, paths))?;
        (files, paths)
    };
    // the plan: these files as they are now. Preview and record rest on it
    let planned = store.plan_sum(&paths).map_err(NoRecord::Store)?;
    if request.expected.as_ref().is_some_and(|s| *s != planned) {
        return Err(NoRecord::Unready(Unready::Changed, paths));
    }
    if request.dry_run {
        return Ok(Recorded::Planned {
            paths,
            sum: planned,
        });
    }
    if request.mode != Mode::Commit
        && paths.is_empty()
        && store.says_the_same().map_err(NoRecord::Store)?
    {
        return Ok(Recorded::Unchanged);
    }
    let prepared = match store.prepare(&paths) {
        Ok(prepared) => prepared,
        // a file that changed meanwhile can also stop the preparation
        Err(error) => {
            return Err(match store.plan_sum(&paths) {
                Ok(sum) if sum == planned => NoRecord::Store(error),
                _ => NoRecord::Unready(Unready::Changed, paths),
            })
        }
    };
    // files may have changed since: what gets written must be what was planned
    let held = store.holds(&prepared, &paths).map_err(NoRecord::Store)?;
    let now = if request.mode == Mode::Reword {
        Vec::new()
    } else {
        store.inspect(&paths).map_err(NoRecord::Store)?
    };
    let moved = now
        .iter()
        .any(|a| files.iter().any(|b| a.path == b.path && a.disk != b.disk));
    let sum = store.plan_sum(&paths).map_err(NoRecord::Store)?;
    if !held || moved || sum != planned {
        return Err(NoRecord::Unready(Unready::Changed, paths));
    }
    store
        .write(prepared)
        .map(Recorded::Written)
        .map_err(NoRecord::Store)
}

/// Explain how the next record treats a path, using the same classification as selection.
pub(crate) fn status(file: &File) -> &'static str {
    if file.tracked == Tracked::Unresolved {
        return "conflict";
    }
    match change(file) {
        Change::Take if file.tracked == Tracked::No => "removed",
        Change::Take if !file.recorded => "added",
        Change::Take => "modified",
        Change::Same => "unchanged",
        Change::Missing => "missing",
        Change::Untracked => "untracked",
        Change::Staged => "staged-and-edited",
        Change::Unknown => "ignored",
    }
}
