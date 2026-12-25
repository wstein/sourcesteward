//! `stw sync --rebase` and `--merge`: a diverged branch (ahead and behind its upstream) is rebased onto the fetched
//! upstream or merged with it, by the installed `git` (gix has neither). Port of the Go `apply` for the actions
//! `rebase` and `merge` (`internal/stwsync/apply.go`); the fast-forward stays in `fast_forward.rs` (gix).
//!
//! Order: gates (clean tracked tree unless `--autostash`), then the journal entry (recovery ref and record
//! `prepared`, no planned tip), then `git`. A rebase or merge that stops on a conflict is left in progress as git
//! leaves it (`conflict`); the record is `failed` with the reason. After a success the branch must stand on a commit
//! that has the fetched upstream tip as ancestor, else the result is `raced`.
use super::journal::{self, Journal};
use crate::git_runner::{self, GitError, Hex40, Op, RemoteRef, RunId};
use crate::output::p2s;
use crate::repo::{self, RepoRef};
use crate::status::{self, HeadFacts};
use std::io::Write as _;

/// What `--rebase` / `--merge` / neither do for a diverged branch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Diverged {
    /// Report the branch as diverged and change nothing.
    #[default]
    Skip,
    Rebase,
    Merge,
}

impl Diverged {
    pub fn verb(self) -> &'static str {
        match self {
            Diverged::Rebase => "rebase",
            Diverged::Merge => "merge",
            Diverged::Skip => "update",
        }
    }
}

/// The result of one rebase or merge.
pub struct Outcome {
    /// `rebased`, `merged`, `conflict`, `autostash-conflict`, `skip` or `error`.
    pub result: &'static str,
    pub reason: String,
    pub err: Option<String>,
    /// Git's own message of a stopped rebase or merge or a kept autostash (at most 1500 bytes).
    pub detail: Option<String>,
    pub journal: Option<journal::Note>,
}

fn out(result: &'static str, reason: impl Into<String>) -> Outcome {
    Outcome {
        result,
        reason: reason.into(),
        err: None,
        detail: None,
        journal: None,
    }
}

/// Git's refusal in one line: its first two message lines, without hints.
fn first_lines(s: &str) -> String {
    let kept: Vec<&str> = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("hint:") && !l.starts_with("Aborting"))
        .take(2)
        .collect();
    if kept.is_empty() {
        "no message".into()
    } else {
        kept.join(" ")
    }
}

fn detail_of(s: &str) -> String {
    let t = s.trim();
    if t.len() <= 1500 {
        return t.to_string();
    }
    let mut end = 1500;
    while !t.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &t[..end])
}

/// A refusal of git that left the branch where it was because local changes are in the way.
fn is_dirty_refusal(text: &str) -> bool {
    let low = text.to_ascii_lowercase();
    [
        "would be overwritten",
        "local changes",
        "unstaged changes",
        "uncommitted changes",
    ]
    .iter()
    .any(|k| low.contains(k))
}

/// `git merge` reads the options of `branch.<name>.mergeoptions` into its own command line, which stw does not follow:
/// a merge is refused then (the plan says so too).
pub(super) fn merge_options_refusal(repo: &gix::Repository, branch: &str) -> Option<String> {
    repo.config_snapshot()
        .string(format!("branch.{branch}.mergeoptions").as_str())
        .map(|_| {
            format!("branch.{branch}.mergeoptions is set; stw does not follow it, unset it or merge with git")
        })
}

/// Rebase or merge the checked-out branch of `r` (`facts` is the state after the fetch). `autostash` is the explicit
/// choice of the flags, `false` without one: the stash flag of the argument vector is always explicit.
pub fn apply(
    r: &RepoRef,
    facts: &HeadFacts,
    mode: Diverged,
    autostash: bool,
    run: &RunId,
) -> Outcome {
    let repo = match repo::open(&r.path) {
        Ok(x) => x,
        Err(e) => return fail("cannot read repository", e.to_string()),
    };
    let (Some(branch), Some(head), Some(tip), Some(up)) = (
        facts.branch.clone(),
        facts.head,
        facts.upstream.tip,
        facts.upstream.short.clone(),
    ) else {
        return fail("invalid-plan", "no branch, commit or upstream".into());
    };
    let (Some(old), Some(target)) = (
        Hex40::parse(&head.to_string()),
        Hex40::parse(&tip.to_string()),
    ) else {
        return fail("invalid-plan", "not a 40 digit object id".into());
    };
    let Some(upstream) = RemoteRef::parse(&format!("refs/remotes/{up}")) else {
        return fail("invalid-plan", format!("upstream {up} is not under origin"));
    };
    if mode == Diverged::Merge {
        if let Some(why) = merge_options_refusal(&repo, &branch) {
            return fail("config-refused", why);
        }
    }
    // refused before anything moves: what `Signer::load` refuses for every commit stw has written
    let sign = match repo::open_for_commit(&r.path) {
        Ok(worktree) => match crate::commit_write::Signer::load(&worktree) {
            Ok(signer) => signer.on(),
            Err(e) => return fail(e.code, e.message),
        },
        Err(e) => return fail("cannot read repository", e.to_string()),
    };
    let op = match mode {
        Diverged::Merge => Op::SyncMerge {
            target,
            autostash,
            sign,
        },
        _ => Op::SyncRebase {
            upstream: upstream.clone(),
            autostash,
            sign,
        },
    };
    if let Err(e) = git_runner::shared().require_version(&op) {
        return fail("git-failed", e.to_string());
    }
    let reference = format!("refs/heads/{branch}");
    let mut j = Journal::new(&repo, run.clone());
    let i = match j.prepare_unplanned(&repo, &reference, &p2s(&r.path), old) {
        Ok(i) => i,
        Err(e) => return fail("journal-failed", e),
    };
    let finish = |j: &mut Journal, state: &str, new: &str, reason: &str| {
        let _ = j.finish(i, state, new, reason);
    };
    // the branch must still be the one that was planned
    let again = status::head_facts(&repo);
    if !matches!(&again, Ok(f) if f.branch.as_deref() == Some(branch.as_str()) && f.head == Some(head))
    {
        finish(&mut j, journal::STATE_FAILED, "", "head-moved");
        let mut o = fail("head-moved", String::new());
        o.journal = Some(j.note(i));
        return o;
    }
    let kept = (sign && autostash).then(|| Kept::of(&repo));
    // Ctrl-C or a closed terminal while the signer waits must not leave the rebase or merge open without a word
    let caught = sign.then(crate::signals::catch);
    let ran = git_runner::shared().run(&r.path, op);
    let after = repo::open(&r.path);
    let killed = matches!(ran, Err(GitError::Exit { code: None, .. }));
    let signal = caught.as_ref().and_then(|c| {
        // the signal that ended Git may reach this process a moment later, and must not after the catch is gone
        (0..if killed { 50 } else { 0 })
            .find_map(|_| {
                c.arrived().or_else(|| {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    None
                })
            })
            .or_else(|| c.arrived())
    });
    if let Some(signal) = signal {
        let said = if ran.is_ok() {
            format!(
                "interrupted; the {} of {} was done",
                mode.verb(),
                p2s(&r.path)
            )
        } else {
            let taken = take_back(
                &r.path,
                mode,
                head,
                kept.as_ref(),
                "interrupted",
                "git was stopped",
            );
            format!(
                "interrupted while git {}d {}: {}",
                mode.verb(),
                p2s(&r.path),
                taken
                    .err
                    .unwrap_or_default()
                    .trim_start_matches("interrupted: ")
            )
        };
        let state = if ran.is_ok() {
            journal::STATE_COMPLETED
        } else {
            journal::STATE_FAILED
        };
        let new = after
            .ok()
            .and_then(|a| a.head_id().ok().map(|h| h.to_string()));
        finish(&mut j, state, &new.unwrap_or_default(), "interrupted");
        eprintln!("stw: {said}");
        drop(caught);
        crate::signals::end_by(signal);
        return fail("interrupted", said);
    }
    drop(caught);
    let mut o = match ran {
        Ok(text) => {
            let text = format!("{}\n{}", String::from_utf8_lossy(&text.stdout), text.stderr);
            finished(&mut j, i, after, &branch, head, tip, mode, &text)
        }
        // no conflict: Git was to sign and wrote no commit
        Err(ref e) if unfinished(e, sign, unmerged(&r.path)).is_some() => {
            let (code, said) = unfinished(e, sign, false).unwrap_or(("git-failed", e.to_string()));
            let mut f = take_back(&r.path, mode, head, kept.as_ref(), code, &said);
            if let GitError::Exit { stderr, .. } = e {
                f.detail = Some(detail_of(stderr));
            }
            finish(&mut j, journal::STATE_FAILED, "", code);
            f
        }
        Err(GitError::Exit { stderr, .. }) => {
            let stopped = after.as_ref().is_ok_and(|a| status::operation(a).is_some());
            if stopped {
                finish(&mut j, journal::STATE_FAILED, "", "stopped on a conflict");
                let reason = match mode {
                    Diverged::Merge => "merge stopped on a conflict; resolve it, then run git commit (or git merge --abort)",
                    _ => "rebase stopped on a conflict; resolve it, then run git rebase --continue (or git rebase --abort)",
                };
                let mut c = out("conflict", reason);
                c.detail = Some(detail_of(&stderr));
                c
            } else if after
                .as_ref()
                .ok()
                .and_then(|a| status::head_facts(a).ok())
                .is_some_and(|f| f.head == Some(head))
                && is_dirty_refusal(&stderr)
            {
                let why = first_lines(&stderr);
                finish(&mut j, journal::STATE_FAILED, "", &why);
                out("skip", format!("git refused: {why}"))
            } else {
                let why = format!("git-failed: {}", first_lines(&stderr));
                finish(&mut j, journal::STATE_FAILED, "", &why);
                let mut f = out("error", "rebase or merge failed");
                f.err = Some(why);
                f
            }
        }
        Err(e) => {
            let why = format!("git-failed: {e}");
            finish(&mut j, journal::STATE_FAILED, "", &why);
            let mut f = out("error", "rebase or merge failed");
            f.err = Some(why);
            f
        }
    };
    o.journal = Some(j.note(i));
    if o.result == "rebased" || o.result == "merged" || o.result == "autostash-conflict" {
        j.retain(&repo);
    }
    o
}

/// The code and the message of a git run that failed because Git was to sign, `None` for any other end: a conflict, or
/// a failure that stopped no commit. The time limit counts: a signer that waits for a passphrase runs into it.
fn unfinished(error: &GitError, sign: bool, conflicted: bool) -> Option<(&'static str, String)> {
    if !sign || conflicted {
        return None;
    }
    match error {
        GitError::Exit { stderr, .. } if crate::commit_write::git_wrote_no_commit(stderr) => {
            let from = stderr
                .find("error:")
                .map_or(stderr.as_str(), |at| &stderr[at..]);
            let (code, what) = if crate::commit_write::git_could_not_sign(stderr) {
                ("signing-failed", "git could not sign a commit")
            } else {
                ("git-failed", "git wrote no commit")
            };
            Some((code, format!("{what}: {}", first_lines(from))))
        }
        // Git was stopped from outside; an interrupt of stw itself is taken care of before
        GitError::Exit { code: None, .. } => {
            Some(("git-failed", "git was terminated by a signal".to_string()))
        }
        GitError::Timeout { .. } => Some((
            "git-failed",
            format!(
                "{error}; a signer that waits for a passphrase or a touch of a key holds Git up"
            ),
        )),
        _ => None,
    }
}

/// What an autostash has to give back: the index, and each changed tracked file as it is before the run.
struct Kept {
    index: Option<Vec<u8>>,
    /// `None` when the changed files could not be listed.
    files: Option<Vec<(std::path::PathBuf, Option<(bool, Vec<u8>)>)>>,
}

impl Kept {
    fn of(repo: &gix::Repository) -> Self {
        let files = repo.workdir().and_then(|root| {
            let changes = status::changes_opts(repo, false, true).ok()?;
            changes
                .paths
                .iter()
                .map(|path| {
                    use gix::bstr::ByteSlice as _;
                    let path = root.join(gix::path::from_bstr(path.as_bstr()).ok()?);
                    let content = content(&path);
                    Some((path, content))
                })
                .collect()
        });
        Self {
            index: std::fs::read(repo.index_path()).ok(),
            files,
        }
    }

    /// Whether every changed file is byte for byte as it was. An abort that was stopped, or one that could not apply
    /// the autostash, leaves them as the commit has them; a line ending that Git converts on the way back differs too.
    fn is_back(&self) -> bool {
        self.files
            .as_ref()
            .is_some_and(|files| files.iter().all(|(path, was)| content(path) == *was))
    }
}

/// The executable bit and the bytes of a file, the target of a link; `None` for what is neither.
fn content(path: &std::path::Path) -> Option<(bool, Vec<u8>)> {
    use std::os::unix::fs::PermissionsExt as _;
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.is_symlink() {
        let target = std::fs::read_link(path).ok()?;
        return Some((false, target.into_os_string().into_encoded_bytes()));
    }
    let executable = meta.permissions().mode() & 0o100 != 0;
    meta.is_file()
        .then(|| std::fs::read(path).ok())
        .flatten()
        .map(|bytes| (executable, bytes))
}

/// Write the index of before the run over the one of now: the files are the same, what is staged is not.
fn put_back(path: &std::path::Path, index: &[u8]) -> std::result::Result<(), String> {
    let repo = repo::open(path).map_err(|e| e.to_string())?;
    let mut lock = gix::lock::File::acquire_to_update_resource(
        repo.index_path(),
        gix::lock::acquire::Fail::Immediately,
        None,
        Default::default(),
    )
    .map_err(|e| e.to_string())?;
    lock.write_all(index).map_err(|e| e.to_string())?;
    lock.commit().map(drop).map_err(|e| e.to_string())
}

/// Whether the index holds a conflict.
fn unmerged(path: &std::path::Path) -> bool {
    repo::open(path)
        .ok()
        .and_then(|repo| {
            let index = repo.index_or_empty().ok()?;
            let found = index
                .entries()
                .iter()
                .any(|e| e.stage() != gix::index::entry::Stage::Unconflicted);
            Some(found)
        })
        .unwrap_or(false)
}

/// Abort the rebase or merge that a failed commit left open, and say where that leaves the branch.
fn take_back(
    path: &std::path::Path,
    mode: Diverged,
    head: gix::ObjectId,
    kept: Option<&Kept>,
    code: &str,
    said: &str,
) -> Outcome {
    // A signal must not stop this halfway, and no `catch` of the caller can be counted on to note it. While this is
    // held, stw ignores it, and so does the Git started here, which takes that over from stw.
    let _held = crate::signals::hold();
    let verb = mode.verb();
    let open = || {
        repo::open(path)
            .ok()
            .and_then(|a| status::operation(&a))
            .is_some()
    };
    let aborted = open().then(|| {
        let merge = mode == Diverged::Merge;
        git_runner::shared().run(path, Op::SyncAbort { merge })
    });
    let back = !open()
        && repo::open(path)
            .ok()
            .and_then(|a| status::head_facts(&a).ok())
            .is_some_and(|f| f.head == Some(head));
    let left = if back && kept.is_some_and(|kept| !kept.is_back()) {
        format!(
            "the {verb} was taken back, but not all your files are byte for byte as before (Git may have changed \
             line endings, else a change is still in the stash); see git status and git stash list"
        )
    } else if back {
        match kept
            .and_then(|kept| kept.index.as_deref())
            .filter(|_| !unmerged(path))
            .map(|index| put_back(path, index))
        {
            Some(Err(e)) => format!(
                "the files are as they were, but what was staged could not be staged again: {e}"
            ),
            _ => "nothing was changed".to_string(),
        }
    } else {
        let why = match aborted {
            Some(Err(e)) => format!(" ({e})"),
            _ => String::new(),
        };
        format!("the {verb} could not be taken back{why}; see git status, then git {verb} --abort")
    };
    fail(code, format!("{said}; {left}"))
}

fn fail(what: &str, detail: String) -> Outcome {
    let mut o = out("error", "rebase or merge failed");
    o.err = Some(if detail.is_empty() {
        what.to_string()
    } else {
        format!("{what}: {detail}")
    });
    o
}

/// After a successful git run: where the branch stands, whether the upstream tip is below it, and the record.
#[allow(clippy::too_many_arguments)]
fn finished(
    j: &mut Journal,
    i: usize,
    after: crate::error::Result<gix::Repository>,
    branch: &str,
    old: gix::ObjectId,
    tip: gix::ObjectId,
    mode: Diverged,
    text: &str,
) -> Outcome {
    let raced = |j: &mut Journal| {
        let _ = j.finish(i, journal::STATE_FAILED, "", "raced");
        let mut f = out("error", "rebase or merge failed");
        f.err = Some("raced".into());
        f
    };
    let Ok(repo) = after else {
        return raced(j);
    };
    let on_branch_head = status::head_facts(&repo)
        .ok()
        .is_some_and(|f| f.branch.as_deref() == Some(branch));
    let ref_tip = repo
        .try_find_reference(format!("refs/heads/{branch}").as_str())
        .ok()
        .flatten()
        .and_then(|x| x.target().try_id().map(gix::oid::to_owned));
    let head_tip = repo.head_id().ok().map(gix::Id::detach);
    let (true, Some(new), Some(at)) = (on_branch_head, head_tip, ref_tip) else {
        return raced(j);
    };
    if at != new {
        return raced(j);
    }
    if new == old || !repo::is_ancestor(&repo, tip, new).unwrap_or(false) {
        return raced(j);
    }
    let conflicted = text.contains("resulted in conflicts");
    let note_err = j
        .finish(i, journal::STATE_COMPLETED, &new.to_string(), "")
        .err();
    let (a, b) = (old.to_string(), new.to_string());
    let range = format!("{}..{}", &a[..7], &b[..7]);
    let mut o = out(
        if mode == Diverged::Merge {
            "merged"
        } else {
            "rebased"
        },
        range,
    );
    if let Some(e) = note_err {
        o.reason += &format!("; the journal record stays incomplete: {e}");
    }
    if conflicted {
        o.result = "autostash-conflict";
        o.reason =
            "your changes are kept in the stash; resolve with git stash pop or git stash drop"
                .into();
        o.detail = Some(detail_of(text));
    }
    o
}

#[cfg(test)]
mod tests {
    use super::{unfinished, GitError};

    #[test]
    fn a_time_limit_while_git_signs_takes_the_run_back() {
        let timeout = GitError::Timeout { secs: 120 };
        let (code, said) = unfinished(&timeout, true, false).unwrap();
        assert_eq!(code, "git-failed");
        assert!(said.contains("passphrase"), "{said}");
        assert_eq!(unfinished(&timeout, false, false), None);
        assert_eq!(unfinished(&timeout, true, true), None);
    }

    #[test]
    fn a_git_that_was_killed_while_it_signs_takes_the_run_back() {
        let killed = GitError::Exit {
            code: None,
            stderr: "Rebasing (1/1)".into(),
        };
        assert_eq!(unfinished(&killed, true, false).unwrap().0, "git-failed");
        assert_eq!(unfinished(&killed, false, false), None);
    }
}
