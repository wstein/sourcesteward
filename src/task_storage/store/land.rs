//! Land the saved Revision of a finished Task on its Stream, by fast-forward only.
use super::*;
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::task_storage::{Lifecycle, Task};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod remote;
use remote::{Failed, Remote};

/// What an approval is asked for.
pub struct Request {
    pub task: String,
    pub revision: u64,
    pub occurrence: String,
    pub head: String,
}

/// Why one saved Revision counts as approved. Whoever answers must only approve when a CLEAR of an independent
/// reviewer on exactly this occurrence is neither withdrawn nor opposed by a standing independent vote below zero,
/// and no blocking finding is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    /// The votes that approve.
    pub votes: Vec<String>,
    /// The review ref and the tip that the answer was read from (none: the ref does not exist), if the reviews
    /// live beside the State. The ref is held while the Stream moves, and the landing is refused when it moved on.
    pub review: Option<(String, Option<String>)>,
}

/// The reason of a refusal is shown to the caller.
type Approve<'a> = &'a dyn Fn(&Request) -> std::result::Result<Approval, String>;

#[derive(Debug, Default)]
pub struct Options {
    /// Only look whether the Task could land. Writes nothing and runs no check.
    pub dry_run: bool,
    /// Commands that must pass on the exact commit to be landed, in this order.
    pub checks: Vec<String>,
}

/// A command that passed on the landed commit. Private: a command can hold anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub command: String,
    pub exit: i32,
}

#[derive(Debug)]
pub struct Outcome {
    pub task: String,
    pub revision: u64,
    /// The full branch name of the Stream.
    pub branch: String,
    /// The remote that has the Stream, none for a repository without a remote.
    pub remote: Option<String>,
    pub old: String,
    pub new: String,
    pub records: Vec<String>,
    /// The required checks that ran. None ran when none was required, and never in a preview.
    pub checks: Vec<Check>,
    /// The Records were already on the Stream: an interrupted landing was concluded.
    pub resumed: bool,
    /// What the caller still has to look after.
    pub warnings: Vec<String>,
}

/// Private, in the State. Written before the Stream moves: while the Task is open it says that a landing was begun,
/// and once the Task is landed it is the evidence of it.
#[derive(Serialize, Deserialize)]
struct Landing {
    version: u64,
    task: String,
    revision: u64,
    occurrence: String,
    branch: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote: Option<Remote>,
    old: String,
    new: String,
    /// Where the local branch of a remote Stream was: it may lag behind `old`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    local: Option<String>,
    records: Vec<String>,
    checks: Vec<Check>,
    votes: Vec<String>,
    /// The review ref held while the Stream moves.
    review: Option<String>,
    actor: String,
    at: i64,
}

fn landing_path(id: &str) -> String {
    format!("landing/{id}.json")
}

/// The metadata of one Task that a landing is decided on.
type Subject = [Option<gix::ObjectId>; 5];

fn subject(tree: &gix::Tree<'_>, id: &str) -> Result<Subject> {
    let paths = [
        format!("tasks/{}/{id}.cbor", &id[..2]),
        format!("claims/{id}.json"),
        format!("finished/{id}"),
        format!("revisions/{id}"),
        format!("holders/{id}.json"),
    ];
    let mut found = [None; 5];
    for (slot, path) in found.iter_mut().zip(paths) {
        let entry = tree.lookup_entry_by_path(path.as_str()).map_err(refusal)?;
        *slot = entry.map(|entry| entry.object_id());
    }
    Ok(found)
}

fn state_tree(repo: &gix::Repository) -> Result<(gix::ObjectId, gix::Tree<'_>)> {
    let state = snapshot(repo)
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("run stw init first"))?;
    let tree = repo
        .find_commit(state)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    Ok((state, tree))
}

/// A file to write, or to remove.
type Write = (String, Option<Vec<u8>>);

/// Commit what `plan` answers for the current State; asked again when another writer was faster. Nothing to write
/// ends it.
fn edit_state(
    repo: &gix::Repository,
    message: &str,
    plan: impl Fn(&gix::Tree<'_>) -> Result<Vec<Write>>,
) -> Result<()> {
    for attempt in 0..32 {
        let (old, tree) = state_tree(repo)?;
        let writes = plan(&tree)?;
        if writes.is_empty() {
            return Ok(());
        }
        let (name, email) = crate::replay::configured_user(repo)
            .ok_or_else(|| Error::preflight("configure Git user.name and user.email"))?;
        let signature = gix::actor::Signature {
            name,
            email,
            time: gix::date::Time::now_local_or_utc(),
        };
        let mut time = Default::default();
        let actor = signature.to_ref(&mut time);
        let mut edit = tree.edit().map_err(failure)?;
        for (path, bytes) in writes {
            match bytes {
                Some(bytes) => {
                    let blob = repo.write_blob(bytes).map_err(failure)?;
                    edit.upsert(path.as_str(), EntryKind::Blob, blob)
                        .map_err(failure)?;
                }
                None => {
                    edit.remove(path.as_str()).map_err(failure)?;
                }
            }
        }
        let tree = edit.write().map_err(failure)?;
        let commit = repo
            .new_commit_as(actor, actor, message, tree, [old])
            .map_err(failure)?;
        let previous = PreviousValue::MustExistAndMatch(old.into());
        match repo.reference(STATE, commit.id, previous, message) {
            Ok(_) => return Ok(()),
            Err(_)
                if snapshot(repo).map_err(failure)? != Some(old)
                    || repo.common_dir().join(format!("{STATE}.lock")).exists() => {}
            Err(error) => return Err(failure(error)),
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(repo))
}

fn begun(tree: &gix::Tree<'_>, id: &str) -> Result<Option<Landing>> {
    let path = landing_path(id);
    if tree
        .lookup_entry_by_path(path.as_str())
        .map_err(refusal)?
        .is_none()
    {
        return Ok(None);
    }
    let landing: Landing =
        serde_json::from_slice(&blob(tree, &path).map_err(refusal)?).map_err(refusal)?;
    if landing.version != 1 || landing.task != id {
        return Err(Error::preflight("unsupported landing record"));
    }
    Ok(Some(landing))
}

/// A Task whose landing was begun and not concluded must not change: every command that changes a Task calls this
/// with the tree it writes on.
pub(crate) fn require_no_open_landing(tree: &gix::Tree<'_>, id: &str) -> Result<()> {
    let path = landing_path(id);
    let found = tree
        .lookup_entry_by_path(path.as_str())
        .map_err(refusal)?
        .is_some();
    if found && stored_task(tree, id)?.lifecycle == Lifecycle::Open {
        return Err(Error::preflight(format!(
            "a landing of Task {id} is open; run stw task land {id} first"
        )));
    }
    Ok(())
}

/// Remove the record of a landing that did not move the Stream.
fn drop_plan(repo: &gix::Repository, id: &str) -> Result<()> {
    edit_state(repo, &format!("Drop landing of Task {id}"), |tree| {
        let open = stored_task(tree, id)?.lifecycle == Lifecycle::Open;
        Ok(match begun(tree, id)? {
            Some(_) if open => vec![(landing_path(id), None)],
            _ => vec![],
        })
    })
}

/// Close the Task whose Records are on the Stream. Every confirmed landing passes here, so what follows a landing
/// belongs after this.
fn conclude(repo: &gix::Repository, id: &str) -> Result<()> {
    edit_state(repo, &format!("Land Task {id}"), |tree| {
        let mut task = stored_task(tree, id)?;
        if task.lifecycle == Lifecycle::Landed {
            return Ok(vec![]);
        }
        let landing = begun(tree, id)?
            .ok_or_else(|| Error::repository("the record of the landing disappeared"))?;
        let records: Vec<String> = task.records.iter().flatten().map(|r| r.hex()).collect();
        if task.lifecycle != Lifecycle::Open || records != landing.records {
            return Err(Error::repository(format!(
                "Task {id} changed although its Records are on {}",
                landing.branch
            )));
        }
        task.lifecycle = Lifecycle::Landed;
        let path = format!("tasks/{}/{id}.cbor", &id[..2]);
        Ok(vec![(
            path,
            Some(Entry::Task(task).bytes().map_err(refusal)?),
        )])
    })
}

/// One landing of a Task at a time. The lock goes with its process; the file stays.
fn task_lock(repo: &gix::Repository, id: &str) -> Result<std::fs::File> {
    let path = repo.common_dir().join(format!("stw-land-{id}.flock"));
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::preflight(format!(
            "Task {id} is being landed by another process; wait for it and look again"
        ))),
        Err(std::fs::TryLockError::Error(error)) => Err(error.into()),
    }
}

/// The lock file of the review ref, so that no vote or finding is added while the Stream moves. It names the Task:
/// a landing that was killed leaves it, and only a later landing of the same Task releases it.
struct Held(PathBuf);

impl Drop for Held {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(super) fn lock_mark(id: &str) -> String {
    format!("landing of Task {id} by stw\n")
}

fn lock_path(repo: &gix::Repository, refname: &str) -> Result<PathBuf> {
    gix::refs::FullName::try_from(refname).map_err(refusal)?;
    if !refname.starts_with("refs/") {
        return Err(Error::preflight("expected a review ref below refs/"));
    }
    let storage = repo.config_snapshot().string("extensions.refstorage");
    if storage.is_some_and(|storage| storage.as_slice() != b"files") {
        return Err(Error::preflight(
            "this repository does not store refs as files; stw cannot hold its review ref while landing",
        ));
    }
    Ok(repo.common_dir().join(format!("{refname}.lock")))
}

/// Remove the lock that a killed landing of this Task left. Only under the lock of the Task.
fn release_left(repo: &gix::Repository, id: &str, refname: &str) -> Result<()> {
    let path = lock_path(repo, refname)?;
    if std::fs::read_to_string(&path).is_ok_and(|text| text == lock_mark(id)) {
        std::fs::remove_file(&path)?;
    }
    Ok(())
}

fn hold_review(
    repo: &gix::Repository,
    id: &str,
    refname: &str,
    expected: Option<&str>,
) -> Result<Held> {
    let path = lock_path(repo, refname)?;
    let folder = path.parent().ok_or_else(|| failure("review ref path"))?;
    std::fs::create_dir_all(folder)?;
    // Linked into place, so that the lock never exists without its mark.
    let mut mark = tempfile::NamedTempFile::new_in(folder)?;
    std::io::Write::write_all(&mut mark, lock_mark(id).as_bytes())?;
    if let Err(error) = std::fs::hard_link(mark.path(), &path) {
        return Err(if error.kind() == std::io::ErrorKind::AlreadyExists {
            Error::preflight(format!(
                "the reviews of Task {id} are being written ({}); retry, and remove the file only if no stw or git \
                 process is running",
                path.display()
            ))
        } else {
            error.into()
        });
    }
    let held = Held(path);
    let tip = repo
        .try_find_reference(refname)
        .map_err(refusal)?
        .and_then(|found| found.try_id().map(|id| id.to_string()));
    if tip.as_deref() != expected {
        return Err(Error::preflight(format!(
            "the reviews of Task {id} changed while landing; nothing was landed"
        )));
    }
    Ok(held)
}

/// The checkout the required checks run in, of exactly the commit to be landed. Its name is fixed for the Task, so
/// that a later landing removes what a killed one left.
struct Candidate {
    root: PathBuf,
    path: String,
}

/// The name of the temporary checkout of a Task, in whatever temporary directory it was made.
fn candidate_name(repo: &gix::Repository, id: &str) -> Result<String> {
    let (_, tree) = state_tree(repo)?;
    let repository = key(registered(&tree).map_err(refusal)?.repository);
    Ok(format!("stw-land-{repository}-{id}"))
}

fn git_root(repo: &gix::Repository) -> PathBuf {
    crate::repo::worktrees::main_work_tree(repo).unwrap_or_else(|| repo.common_dir().to_owned())
}

fn remove_checkout(root: &Path, path: &str) -> Result<()> {
    let remove = WorktreeOp::RemoveWorktree {
        path: path.to_owned(),
        force: true,
    };
    git_runner::shared()
        .run(root, Op::Worktree(remove))
        .map_err(failure)?;
    Ok(())
}

/// Remove the checkout that a killed check of this Task left. Only under the lock of the Task.
fn remove_candidate(repo: &gix::Repository, id: &str) -> Result<()> {
    let name = candidate_name(repo, id)?;
    for linked in repo.worktrees().map_err(failure)? {
        let Ok(base) = linked.base() else { continue };
        if base.file_name().is_some_and(|found| found == name.as_str()) {
            let path = base
                .to_str()
                .ok_or_else(|| Error::preflight("expected a UTF-8 temporary directory"))?;
            remove_checkout(&git_root(repo), path)?;
        }
    }
    Ok(())
}

impl Candidate {
    fn add(repo: &gix::Repository, id: &str, head: &str) -> Result<Self> {
        let folder = std::env::temp_dir()
            .canonicalize()?
            .join(candidate_name(repo, id)?);
        let path = folder
            .to_str()
            .ok_or_else(|| Error::preflight("expected a UTF-8 temporary directory"))?
            .to_owned();
        let candidate = Self {
            root: git_root(repo),
            path,
        };
        if folder.symlink_metadata().is_ok() {
            return Err(Error::preflight(format!(
                "{} is in the way of the checks and is not a worktree of this repository; move it away",
                candidate.path
            )));
        }
        create_own_folder(&folder)?;
        let base = Hex40::parse(head).ok_or_else(|| Error::preflight("expected SHA-1"))?;
        let add = WorktreeOp::AddWorktree {
            path: candidate.path.clone(),
            base,
            checkout: true,
        };
        git_runner::shared()
            .run(&candidate.root, Op::Worktree(add))
            .map_err(failure)?;
        Ok(candidate)
    }

    /// The command must pass and leave the commit and its files as they were, ignored files aside.
    fn check(&self, command: &str, head: &str) -> Result<Check> {
        eprintln!("stw: check: {command}");
        let path = Path::new(&self.path);
        let code = crate::check_runner::run(path, command)?;
        let failed = |why: String| {
            Err(Error::repository(format!(
                "{why}: {command}; nothing was landed"
            )))
        };
        if crate::signals::stopped() {
            return failed("the check was interrupted".into());
        }
        if code != Some(0) {
            let how = code.map_or("a signal".to_owned(), |code| format!("exit {code}"));
            return failed(format!("the check ended with {how}"));
        }
        let there = crate::repo::open(path).map_err(refusal)?;
        let detached = there.head_name().map_err(failure)?.is_none();
        if !detached || there.head_id().map_err(failure)?.to_string() != head {
            return failed("the check moved HEAD".into());
        }
        let left = git_runner::shared()
            .run(path, Op::Worktree(WorktreeOp::StatusAll))
            .map_err(failure)?;
        if !left.stdout.is_empty() {
            return failed("the check changed files".into());
        }
        Ok(Check {
            command: command.to_owned(),
            exit: 0,
        })
    }
}

/// An empty folder that only its user can enter, for git to check out into.
fn create_own_folder(folder: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)?;
    Ok(())
}

impl Drop for Candidate {
    fn drop(&mut self) {
        if let Err(error) = remove_checkout(&self.root, &self.path) {
            eprintln!(
                "warning: the checkout of the checks stays at {}: {error}",
                self.path
            );
        }
    }
}

fn run_checks(
    repo: &gix::Repository,
    id: &str,
    head: &str,
    commands: &[String],
) -> Result<Vec<Check>> {
    let candidate = Candidate::add(repo, id, head)?;
    crate::journal::kill_point("land-checking");
    commands
        .iter()
        .map(|command| candidate.check(command, head))
        .collect()
}

/// Everything a landing was decided on.
struct Plan {
    subject: Subject,
    outcome: Outcome,
    approval: Approval,
    /// The checkout of the Stream's branch, when there is one.
    checkout: Option<PathBuf>,
    remote: Option<Remote>,
    /// The tip of the local branch of a remote Stream.
    local: Option<String>,
}

fn open_in(dir: &Path) -> Result<gix::Repository> {
    let found = crate::repo::discover::discover(dir)
        .ok_or_else(|| Error::preflight("not a Git repository"))?;
    crate::repo::open_for_commit(found.git_dir()).map_err(refusal)
}

fn commit_id(hex: &str) -> Result<gix::ObjectId> {
    gix::ObjectId::from_hex(hex.as_bytes()).map_err(refusal)
}

/// The working trees that have `branch` checked out.
fn checkouts(repo: &gix::Repository, branch: &str) -> Vec<PathBuf> {
    let wanted = format!("ref: {branch}");
    let on = |git_dir: &Path| {
        std::fs::read_to_string(git_dir.join("HEAD")).is_ok_and(|head| head.trim() == wanted)
    };
    let mut found = Vec::new();
    if let Some(main) = crate::repo::worktrees::main_work_tree(repo) {
        if on(repo.common_dir()) {
            found.push(main);
        }
    }
    let linked = std::fs::read_dir(repo.common_dir().join("worktrees"));
    for admin in linked.into_iter().flatten().flatten() {
        if on(&admin.path()) {
            let link = std::fs::read_to_string(admin.path().join("gitdir")).unwrap_or_default();
            found.extend(Path::new(link.trim()).parent().map(Path::to_owned));
        }
    }
    found
}

/// A rebase or bisect of the branch detaches its HEAD: moving the branch under it would break that work. Answers
/// with the git directory of the worktree that does one.
fn detached_work(repo: &gix::Repository, branch: &str) -> Option<PathBuf> {
    let short = branch.strip_prefix("refs/heads/").unwrap_or(branch);
    let linked = std::fs::read_dir(repo.common_dir().join("worktrees"));
    let admins = std::iter::once(repo.common_dir().to_owned()).chain(
        linked
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path()),
    );
    for admin in admins {
        let names = |file: &str, wanted: &str| {
            std::fs::read_to_string(admin.join(file))
                .is_ok_and(|text| text.lines().any(|line| line == wanted))
        };
        let rebased = [
            "rebase-merge/head-name",
            "rebase-apply/head-name",
            "rebase-merge/update-refs",
        ]
        .iter()
        .any(|file| names(file, branch));
        if rebased || names("BISECT_START", short) {
            return Some(admin);
        }
    }
    None
}

fn stored_task(tree: &gix::Tree<'_>, id: &str) -> Result<Task> {
    let bytes = blob(tree, &format!("tasks/{}/{id}.cbor", &id[..2]))
        .map_err(|_| Error::preflight(format!("no Task {id}")))?;
    let document = Document::read(&bytes).map_err(refusal)?;
    // Landing rewrites the Task: unknown fields would be lost.
    let Document::Known(Entry::Task(task)) = document else {
        return Err(Error::preflight(format!(
            "this version cannot rewrite Task {id}; use a newer stw"
        )));
    };
    if key(task.id) != id {
        return Err(Error::preflight("Task identity mismatch"));
    }
    Ok(task)
}

/// Every condition of a landing, read from one metadata tree. The preview and the landing both use it.
fn plan(repo: &gix::Repository, id: &str, approve: Approve<'_>) -> Result<Plan> {
    // The record of the landing is written with it.
    crate::replay::configured_user(repo)
        .ok_or_else(|| Error::preflight("configure Git user.name and user.email"))?;
    let (state, tree) = state_tree(repo)?;
    let task = stored_task(&tree, id)?;
    match task.lifecycle {
        Lifecycle::Open => {}
        Lifecycle::Landed => return Err(Error::preflight(format!("Task {id} is already landed"))),
        _ => {
            return Err(Error::preflight(format!(
                "Task {id} is abandoned; run stw task reopen {id} first"
            )))
        }
    }
    let claimed = tree
        .lookup_entry_by_path(format!("claims/{id}.json").as_str())
        .map_err(refusal)?
        .is_some();
    let finished = tree
        .lookup_entry_by_path(format!("finished/{id}/current.json").as_str())
        .map_err(refusal)?
        .is_some();
    if claimed || !finished {
        return Err(Error::preflight(format!(
            "Task {id} is not finished; its author finishes and saves it with stw task finish --save"
        )));
    }
    let evidence = save::read_finished(repo, &tree, state, id, None)?;
    let manifest = evidence.manifest.as_ref().ok_or_else(|| {
        Error::preflight(format!(
            "Task {id} has no Records; there is nothing to land"
        ))
    })?;
    let digest = manifest.revision().map_err(refusal)?.digest;
    let saved = match evidence.current {
        Some(saved) if saved.digest == digest => saved,
        _ => {
            return Err(Error::preflight(format!(
                "the finished state of Task {id} is not saved; run stw task save {id}"
            )))
        }
    };
    let registration = registered(&tree).map_err(refusal)?;
    let branch = registration
        .streams
        .into_iter()
        .find(|stream| stream.id == task.target)
        .ok_or_else(|| Error::preflight("the Stream of the Task is not registered"))?
        .branch;
    let remote = remote::authority(repo, &branch)?;
    let local = crate::repo::resolve(repo, &branch)
        .ok_or_else(|| Error::preflight(format!("the Stream branch {branch} is missing")))?;
    let (at, tip) = match &remote {
        None => (branch.clone(), local),
        Some(remote) => {
            let at = remote::label(remote);
            let tip = remote::tip(repo, remote)
                .map_err(Error::preflight)?
                .ok_or_else(|| {
                    Error::preflight(format!("{at} is missing; push the Stream first"))
                })?;
            (at, tip)
        }
    };
    let base = commit_id(&manifest.base.hex())?;
    let head = commit_id(&manifest.head.hex())?;
    let there = match &remote {
        None => crate::repo::is_ancestor(repo, head, tip).map_err(refusal)?,
        Some(remote) => remote::holds(repo, remote, tip, head).map_err(Error::preflight)?,
    };
    if there {
        return Err(Error::preflight(format!(
            "the Records of Task {id} are already on {at}, but no landing is recorded; there is nothing to do"
        )));
    }
    if tip != base {
        return Err(Error::preflight(format!(
            "the base of Task {id} is out of date: {at} is at {tip}, the saved Revision starts at {base}; \
             bring the Task onto {at}, finish it with stw task finish --save and get the new Revision reviewed"
        )));
    }
    let checkout = match &remote {
        None => local_checkout(repo, &branch, head)?,
        // The local branch follows the remote after the landing: it may lag, never lead.
        Some(_) => {
            if !crate::repo::is_ancestor(repo, local, base).map_err(refusal)? {
                return Err(Error::preflight(format!(
                    "{branch} holds Records that {at} does not; push or move them before landing"
                )));
            }
            None
        }
    };
    let approval = approve(&Request {
        task: id.to_owned(),
        revision: saved.number,
        occurrence: key(saved.occurrence),
        head: head.to_string(),
    })
    .map_err(Error::preflight)?;
    if let Some(remote) = &remote {
        remote::probe(repo, remote, &tip.to_string(), &head.to_string())?;
    }
    Ok(Plan {
        outcome: Outcome {
            task: id.to_owned(),
            revision: saved.number,
            branch,
            remote: remote.as_ref().map(|remote| remote.name.clone()),
            old: tip.to_string(),
            new: head.to_string(),
            records: manifest.records.iter().map(|r| r.hex()).collect(),
            checks: Vec::new(),
            resumed: false,
            warnings: Vec::new(),
        },
        approval,
        checkout,
        local: remote.as_ref().map(|_| local.to_string()),
        remote,
        subject: subject(&tree, id)?,
    })
}

/// The one checkout of the Stream's branch, if it can follow to `head`.
fn local_checkout(
    repo: &gix::Repository,
    branch: &str,
    head: gix::ObjectId,
) -> Result<Option<PathBuf>> {
    if let Some(admin) = detached_work(repo, branch) {
        return Err(Error::preflight(format!(
            "a rebase or bisect of {branch} is in progress (see {}); finish or abort it before landing",
            admin.display()
        )));
    }
    let found = checkouts(repo, branch);
    if let Some(gone) = found.iter().find(|dir| !dir.is_dir()) {
        return Err(Error::preflight(format!(
            "{branch} is checked out in {}, which is missing; bring the folder back or run git worktree prune",
            gone.display()
        )));
    }
    if found.len() > 1 {
        return Err(Error::preflight(format!(
            "{branch} is checked out in {} working trees; keep it in one",
            found.len()
        )));
    }
    let checkout = found.into_iter().next();
    if let Some(dir) = &checkout {
        let there = crate::repo::open(dir).map_err(refusal)?;
        if let Some(operation) = crate::status::operation(&there) {
            return Err(Error::preflight(format!(
                "{operation} in progress in {}",
                dir.display()
            )));
        }
        crate::sync::fast_forward::check(&there, head).map_err(|e| {
            Error::preflight(format!("{} cannot follow the Stream: {e}", dir.display()))
        })?;
    }
    Ok(checkout)
}

fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// A landing killed after the ref moved can leave a checkout on the old state. It is never overwritten: say how.
fn left_behind(repo: &gix::Repository, landing: &Landing) -> Result<Vec<String>> {
    let old = commit_id(landing.local.as_ref().unwrap_or(&landing.old))?;
    let new = commit_id(&landing.new)?;
    let mut warnings = Vec::new();
    for dir in checkouts(repo, &landing.branch)
        .into_iter()
        .filter(|dir| dir.is_dir())
    {
        let there = crate::repo::open(&dir).map_err(refusal)?;
        let paths = changed_here(repo, &dir, old, new)?;
        if paths.is_empty() {
            continue;
        }
        let (at, paths) = (quoted(&dir.to_string_lossy()), paths.join(" "));
        warnings.push(format!(
            "{at} differs from the landed Records in {paths}; look with git -C {at} diff HEAD -- {paths}; where none \
             of it is your own work, take the landed files with git -C {at} restore --source=HEAD --staged \
             --worktree -- {paths}"
        ));
        if there.git_dir().join("index.lock").exists() {
            warnings.push(format!(
                "{at} has an index.lock; remove it only if no git or stw process is running"
            ));
        }
    }
    Ok(warnings)
}

/// Conclude a landing that was interrupted after the Stream took the Records. Nothing is checked again: what is
/// on the Stream stays landed.
fn resume(repo: &gix::Repository, id: &str, dry_run: bool) -> Result<Option<Outcome>> {
    let (_, tree) = state_tree(repo)?;
    let Some(landing) = begun(&tree, id)? else {
        return Ok(None);
    };
    if stored_task(&tree, id)?.lifecycle != Lifecycle::Open {
        return Ok(None);
    }
    let new = commit_id(&landing.new)?;
    let mut remote = None;
    let warnings = match &landing.remote {
        None => {
            // A Stream that cannot be read proves nothing: the record of the landing must stay.
            let tip = crate::repo::resolve(repo, &landing.branch).ok_or_else(|| {
                Error::preflight(format!(
                    "it is unknown whether {} has the Records of Task {id}: it cannot be read; restore the branch, then run \
                     stw task land {id} again",
                    landing.branch
                ))
            })?;
            if !crate::repo::is_ancestor(repo, new, tip).map_err(refusal)? {
                return Ok(None);
            }
            left_behind(repo, &landing)?
        }
        Some(was) => {
            let seen = remote::look(repo, &landing.branch, was, new)
                .map_err(|why| unknown(id, was, &why))?;
            let place = seen
                .at
                .as_ref()
                .map_or_else(|| remote::short(&landing.branch).to_owned(), remote::label);
            let Some(found) = seen.found else {
                // The same place: the landing is planned again. Another one: the caller must know of it first.
                if !seen.moved {
                    return Ok(None);
                }
                if !dry_run {
                    drop_plan(repo, id)?;
                }
                let released = if dry_run {
                    "a landing releases it"
                } else {
                    "it is released"
                };
                return Err(Error::preflight(format!(
                    "the landing of Task {id} to {} was begun at another URL or branch, and {place} does not have its \
                     Records; {released}; run stw task land {id} again to land on {place}",
                    remote::label(was)
                )));
            };
            let mut warnings = Vec::new();
            if seen.moved {
                warnings.push(format!(
                    "the landing was concluded by what {found} has, which is not the URL or branch of the push"
                ));
            }
            if let Some(now) = &seen.at {
                // A local branch that tracks another branch now must not take these Records there.
                if found != remote::label(now) {
                    warnings.push(format!(
                        "{} tracks {place} now, so it was not moved to the Records on {found}",
                        remote::short(&landing.branch)
                    ));
                } else if !dry_run {
                    warnings.extend(remote::follow(repo, now, &landing.branch, new));
                }
            }
            // A following checkout that was killed has the branch moved and the old files.
            let moved = match crate::repo::resolve(repo, &landing.branch) {
                Some(tip) => crate::repo::is_ancestor(repo, new, tip).map_err(refusal)?,
                None => false,
            };
            if moved {
                warnings.extend(left_behind(repo, &landing)?);
            }
            remote = seen.at.map(|now| now.name);
            warnings
        }
    };
    if !dry_run {
        conclude(repo, id)?;
    }
    Ok(Some(Outcome {
        task: id.to_owned(),
        revision: landing.revision,
        branch: landing.branch,
        remote,
        old: landing.old,
        new: landing.new,
        records: landing.records,
        checks: landing.checks,
        resumed: true,
        warnings,
    }))
}

/// The files between `old` and `new` that differ from `HEAD` in the checkout `dir`, quoted for a shell.
fn changed_here(
    repo: &gix::Repository,
    dir: &Path,
    old: gix::ObjectId,
    new: gix::ObjectId,
) -> Result<Vec<String>> {
    let touched = crate::sync::fast_forward::changed_paths(repo, old, new).map_err(failure)?;
    let there = crate::repo::open(dir).map_err(refusal)?;
    let dirty = crate::status::changes_opts(&there, false, true).map_err(failure)?;
    Ok(touched
        .iter()
        .filter(|path| dirty.paths.contains(*path))
        .map(|path| quoted(&path.to_string()))
        .collect())
}

/// Fast-forward the local branch from exactly `old`, with its checkout when it has one.
fn advance(
    repo: &gix::Repository,
    branch: &str,
    old: gix::ObjectId,
    new: gix::ObjectId,
    checkout: Option<&PathBuf>,
) -> std::result::Result<(), String> {
    match checkout {
        Some(dir) => {
            let there = crate::repo::open(dir).map_err(|e| e.to_string())?;
            crate::sync::fast_forward::fast_forward_with(
                &there,
                new,
                &new.to_string(),
                &mut |head, _| {
                    let on = there.head_name().map_err(|e| e.to_string())?;
                    if head != old || on.is_none_or(|name| name.as_bstr() != branch) {
                        return Err("the checkout changed while landing".into());
                    }
                    Ok(())
                },
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
        }
        None => repo
            .reference(
                branch,
                new,
                PreviousValue::MustExistAndMatch(old.into()),
                format!("merge {new}: Fast-forward"),
            )
            .map(|_| {
                crate::oplog::write::log_ref_update(
                    repo,
                    &crate::oplog::write::RefUpdate {
                        refname: branch,
                        old: Some(old),
                        new: Some(new),
                    },
                );
            })
            .map_err(|e| e.to_string()),
    }
}

/// A move that reports a failure says nothing about the Stream, so the caller has read it again. Only a Stream that
/// was read and does not have the Records proves that nothing was landed and lets the record of the landing go.
/// Otherwise the record stays, and the next landing of the Task finds out.
fn failed_move(repo: &gix::Repository, plan: &Plan, failed: Failed) -> Error {
    let Failed { why, has } = failed;
    let id = &plan.outcome.task;
    let branch = plan
        .remote
        .as_ref()
        .map_or_else(|| plan.outcome.branch.clone(), remote::label);
    let again = format!("run stw task land {id} again");
    let read = || -> std::result::Result<(gix::ObjectId, gix::ObjectId, bool), String> {
        let text = |error: Error| error.to_string();
        let old = commit_id(&plan.outcome.old).map_err(text)?;
        let new = commit_id(&plan.outcome.new).map_err(text)?;
        Ok((old, new, has?))
    };
    match read() {
        Ok((old, new, false)) => {
            if let Err(error) = drop_plan(repo, id) {
                return error;
            }
            let changed = plan.checkout.as_deref().map_or(String::new(), |dir| {
                let paths = changed_here(repo, dir, old, new).unwrap_or_default();
                if paths.is_empty() {
                    return String::new();
                }
                let at = quoted(&dir.to_string_lossy());
                format!(
                    "; files of the Records are already changed in {at}: {}; look with git -C {at} status",
                    paths.join(" ")
                )
            });
            Error::preflight(format!(
                "{branch} did not take the Records, nothing was landed: {why}{changed}"
            ))
        }
        Ok((_, _, true)) => Error::repository(format!(
            "{branch} has the Records of Task {id}, although moving it failed: {why}; {again} to conclude the landing"
        )),
        Err(error) => Error::repository(format!(
            "it is unknown whether {branch} has the Records of Task {id}: {error}; {why}; {again} to find out"
        )),
    }
}

/// Bring the Records onto the Stream: on its remote, or here when there is none.
fn move_stream(repo: &gix::Repository, plan: &Plan) -> std::result::Result<(), Failed> {
    let branch = plan.outcome.branch.as_str();
    let (old, new) = (&plan.outcome.old, &plan.outcome.new);
    if let Some(remote) = &plan.remote {
        return remote::push(repo, remote, old, new);
    }
    let here = || -> std::result::Result<(gix::ObjectId, gix::ObjectId), String> {
        let text = |error: Error| error.to_string();
        Ok((commit_id(old).map_err(text)?, commit_id(new).map_err(text)?))
    };
    let (old, new) = here().map_err(|why| Failed {
        why,
        has: Ok(false),
    })?;
    advance(repo, branch, old, new, plan.checkout.as_ref()).map_err(|why| {
        let has = crate::repo::resolve(repo, branch)
            .ok_or_else(|| "the Stream cannot be read".to_owned())
            .and_then(|tip| {
                crate::repo::is_ancestor(repo, new, tip).map_err(|error| error.to_string())
            });
        Failed { why, has }
    })
}

fn unknown(id: &str, remote: &Remote, why: &str) -> Error {
    Error::repository(format!(
        "it is unknown whether {} has the Records of Task {id}: {why}; the Task stays as it is until \
         stw task land {id} can look it up",
        remote::label(remote)
    ))
}

/// The approval of the command line. It does not read the reviews of a Task Revision yet, so it never approves.
pub(crate) fn no_approval(request: &Request) -> std::result::Result<Approval, String> {
    Err(format!(
        "Revision {}/{} has no effective review approval; this version does not yet use the reviews of a Task Revision, \
         so it cannot be landed",
        request.task, request.revision
    ))
}

/// Land as the command line does, in the current directory.
pub(crate) fn land(id: &str, options: &Options) -> Result<Outcome> {
    let actor = crate::change::claim::claim_agent(None)?;
    land_with(&std::env::current_dir()?, &actor, id, options, &no_approval)
}

pub fn land_with(
    dir: &Path,
    actor: &str,
    id: &str,
    options: &Options,
    approve: Approve<'_>,
) -> Result<Outcome> {
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to land a Task"));
    }
    save::path_id(id)?;
    let repo = open_in(dir)?;
    if options.dry_run {
        return match resume(&repo, id, true)? {
            Some(outcome) => Ok(outcome),
            None => Ok(plan(&repo, id, approve)?.outcome),
        };
    }
    // From here Ctrl-C ends a check and is held while the Stream moves.
    crate::signals::arm_stop().map_err(failure)?;
    let _only = task_lock(&repo, id)?;
    if let Some(left) = begun(&state_tree(&repo)?.1, id)? {
        if let Some(refname) = &left.review {
            release_left(&repo, id, refname)?;
        }
    }
    remove_candidate(&repo, id)?;
    if let Some(outcome) = resume(&repo, id, false)? {
        return Ok(outcome);
    }
    // A record left by a landing that did not move the Stream has no effect and is replaced.
    drop_plan(&repo, id)?;
    let mut ready = plan(&repo, id, approve)?;
    if !options.checks.is_empty() {
        let checks = run_checks(&repo, id, &ready.outcome.new, &options.checks)?;
        // The checks take time: everything must still hold for the commit they ran on.
        let again = plan(&repo, id, approve)?;
        let same = |plan: &Plan| (plan.outcome.old.clone(), plan.outcome.new.clone());
        if same(&again) != same(&ready) || again.subject != ready.subject {
            return Err(Error::preflight(format!(
                "Task {id} or its Stream changed while the checks ran; nothing was landed"
            )));
        }
        ready = again;
        ready.outcome.checks = checks;
    }
    if crate::signals::stopped() {
        return Err(Error::repository("interrupted; nothing was landed"));
    }
    let mut plan = ready;
    begin(&repo, actor, &plan)?;
    let held = match &plan.approval.review {
        Some((refname, tip)) => hold_review(&repo, id, refname, tip.as_deref()).map(Some),
        None => Ok(None),
    };
    let reviews = match held {
        Ok(held) => held,
        Err(error) => {
            drop_plan(&repo, id)?;
            return Err(error);
        }
    };
    crate::journal::kill_point("land-review-held");
    if let Err(failed) = move_stream(&repo, &plan) {
        return Err(failed_move(&repo, &plan, failed));
    }
    drop(reviews);
    crate::journal::kill_point("land-after-move");
    if let Some(remote) = &plan.remote {
        let new = commit_id(&plan.outcome.new)?;
        plan.outcome.warnings = remote::follow(&repo, remote, &plan.outcome.branch, new);
    }
    conclude(&repo, id)?;
    Ok(plan.outcome)
}

/// Write down what is about to be landed, if the Task is still what was checked.
fn begin(repo: &gix::Repository, actor: &str, plan: &Plan) -> Result<()> {
    let outcome = &plan.outcome;
    let id = outcome.task.as_str();
    let (_, tree) = state_tree(repo)?;
    let occurrence = save::last_saved(&tree, id, stored_task(&tree, id)?.id)?
        .ok_or_else(|| Error::preflight("the saved Revision disappeared"))?
        .occurrence;
    let record = serde_json::to_vec(&Landing {
        version: 1,
        task: id.to_owned(),
        revision: outcome.revision,
        occurrence: key(occurrence),
        branch: outcome.branch.clone(),
        remote: plan.remote.clone(),
        old: outcome.old.clone(),
        new: outcome.new.clone(),
        local: plan.local.clone(),
        records: outcome.records.clone(),
        checks: outcome.checks.clone(),
        votes: plan.approval.votes.clone(),
        review: plan.approval.review.as_ref().map(|(name, _)| name.clone()),
        actor: actor.to_owned(),
        at: gix::date::Time::now_local_or_utc().seconds,
    })
    .map_err(failure)?;
    edit_state(repo, &format!("Plan landing of Task {id}"), |tree| {
        if subject(tree, id)? != plan.subject {
            return Err(Error::preflight(format!(
                "Task {id} changed while landing; nothing was landed"
            )));
        }
        Ok(vec![(landing_path(id), Some(record.clone()))])
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No State exists here: dropping the record of the landing would fail and show in the message.
    #[test]
    fn a_failed_move_keeps_the_record_unless_the_stream_is_read_without_the_records() {
        let temp = tempfile::tempdir().unwrap();
        gix::init(temp.path()).unwrap();
        let repo = crate::repo::open_original_objects(temp.path()).unwrap();
        let tree = repo
            .write_object(gix::objs::Tree::empty())
            .unwrap()
            .detach();
        let commit = |message: &str, parents: &[gix::ObjectId]| {
            let signature = gix::actor::SignatureRef {
                name: "Example".into(),
                email: "example@example.test".into(),
                time: "0 +0000",
            };
            repo.new_commit_as(signature, signature, message, tree, parents.iter().copied())
                .unwrap()
                .id
        };
        let old = commit("old", &[]);
        let new = commit("new", &[old]);
        let plan = Plan {
            subject: [None; 5],
            outcome: Outcome {
                task: "0".repeat(21),
                revision: 1,
                branch: "refs/heads/main".into(),
                remote: None,
                old: old.to_string(),
                new: new.to_string(),
                records: vec![new.to_string()],
                checks: Vec::new(),
                resumed: false,
                warnings: Vec::new(),
            },
            approval: Approval {
                votes: Vec::new(),
                review: None,
            },
            checkout: None,
            remote: None,
            local: None,
        };
        let said = |has| {
            let why = "the ref could not be put back".to_owned();
            failed_move(&repo, &plan, Failed { why, has }).to_string()
        };
        assert!(said(Ok(true)).contains("has the Records of Task"));
        assert!(said(Err("gone".into())).contains("it is unknown whether"));
    }
}
