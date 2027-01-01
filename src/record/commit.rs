//! A record in a plain Git worktree: its plan sum, `git commit` on a private index and what can go
//! wrong there. The bookkeeping around the write is the caller's `Ledger`.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use gix::ObjectId;
use serde_json::{json, Value};

use super::domain::{File, FileStore, Mode, RecordStore, Step};
use super::git::GitFiles;
use super::publish::{path_failed, take_back, tree_of, CommitIndex, Content, Refusal, Result};
use crate::commit_write::Signer;
use crate::git_runner::{self, Op, WorktreeOp};

/// What the owner of the worktree notes about a record.
pub(crate) trait Ledger {
    type Receipt;
    /// Refuse when HEAD is no longer the commit the record was planned on.
    fn require_same_head(&self) -> Result<()>;
    /// HEAD of the worktree, and whether it is on a branch.
    fn head(&self) -> Result<(Option<ObjectId>, bool)>;
    /// Note the write before Git runs.
    fn begin(&mut self) -> Result<()>;
    /// `after`: the new HEAD, `None` when Git did not move it.
    fn end(&mut self, after: Option<ObjectId>);
    fn receipt(&mut self, head: ObjectId) -> Result<Self::Receipt>;
}

pub(crate) struct GitRecord<L> {
    top: PathBuf,
    admin: PathBuf,
    before: ObjectId,
    mode: Mode,
    files: GitFiles,
    /// The index as it was when the paths were chosen.
    original: Vec<u8>,
    chosen: Vec<String>,
    patches: Vec<Vec<u8>>,
    message: Vec<u8>,
    ledger: L,
}

fn hook_refusal(message: String) -> Refusal {
    let mut failure = Refusal::new("reword-hook-tree", message, "git status");
    failure.writes = vec!["file"];
    failure
}

fn store_failed(error: crate::error::Error) -> Refusal {
    Refusal::failed(error.to_string())
}

impl<L: Ledger> GitRecord<L> {
    /// Also gives the files of the chosen hunks, when there are any.
    pub(crate) fn new(
        top: &Path,
        admin: &Path,
        before: ObjectId,
        mode: Mode,
        chosen: Vec<String>,
        message: Vec<u8>,
        ledger: L,
    ) -> Result<(Self, Option<Vec<String>>)> {
        let index = admin.join("index");
        let original = fs::read(&index).map_err(|e| path_failed(&index, e))?;
        let (mut hunks, mut patches) = (None, Vec::new());
        if !chosen.is_empty() {
            let dir = tempfile::tempdir().map_err(|e| path_failed(&std::env::temp_dir(), e))?;
            let (paths, found) =
                crate::hunk_select::patches(top, index_copy(admin, dir.path())?, &chosen)
                    .map_err(hunk_refusal)?;
            hunks = Some(paths);
            patches = found;
        }
        let record = Self {
            top: top.to_owned(),
            admin: admin.to_owned(),
            before,
            mode,
            files: GitFiles::new(top.to_owned()),
            original,
            chosen,
            patches,
            message,
            ledger,
        };
        Ok((record, hunks))
    }
}

/// A copy of the index for `git diff`, which rewrites the one it reads.
fn index_copy(admin: &Path, into: &Path) -> Result<PathBuf> {
    let copy = into.join("index");
    let index = admin.join("index");
    fs::copy(&index, &copy)
        .map_err(|e| Refusal::failed(format!("{} -> {}: {e}", index.display(), copy.display())))?;
    let time = fs::metadata(&index)
        .and_then(|m| m.modified())
        .map_err(|e| path_failed(&index, e))?;
    fs::File::options()
        .write(true)
        .open(&copy)
        .and_then(|f| f.set_modified(time))
        .map_err(|e| path_failed(&copy, e))?;
    Ok(copy)
}

fn hunk_refusal(fail: crate::hunk_select::Fail) -> Refusal {
    let mut refusal = Refusal::failed(fail.message);
    refusal.code = fail.code;
    refusal.next = "stw commit --list-hunks".into();
    refusal
}

/// The hunks of the tracked files, as one JSON document.
pub(crate) fn list_hunks(top: &Path, admin: &Path, only: &[String]) -> Result<Value> {
    let dir = tempfile::tempdir().map_err(|e| path_failed(&std::env::temp_dir(), e))?;
    crate::hunk_select::list_hunks(top, index_copy(admin, dir.path())?, only).map_err(hunk_refusal)
}

impl<L: Ledger> FileStore for GitRecord<L> {
    type Error = Refusal;

    fn changes(&mut self, named: &[String]) -> Result<Vec<File>> {
        self.files.changes(named).map_err(store_failed)
    }

    fn inspect(&mut self, paths: &[String]) -> Result<Vec<File>> {
        self.files.inspect(paths).map_err(store_failed)
    }

    fn apply(&mut self, step: Step, paths: &[String]) -> Result<()> {
        self.files.apply(step, paths).map_err(store_failed)
    }
}

impl<L: Ledger> RecordStore for GitRecord<L> {
    type Prepared = (Signer, CommitIndex);
    type Receipt = L::Receipt;

    fn plan_sum(&mut self, paths: &[String]) -> Result<String> {
        if self.mode == Mode::Reword {
            let plan = json!([self.before.to_string(), "reword", self.message]);
            return Ok(crate::sha256::hex(plan.to_string().as_bytes()));
        }
        // the index entries of these files, not the whole index: staging another file changes nothing here
        let repo = crate::repo::open(&self.top).map_err(store_failed)?;
        let index_path = self.admin.join("index");
        let index = gix::index::File::at(
            &index_path,
            gix::hash::Kind::Sha1,
            false,
            Default::default(),
        )
        .map_err(|e| path_failed(&index_path, e))?;
        let index = super::git::listed(&repo, &index).map_err(store_failed)?;
        let items: Vec<Value> = paths
            .iter()
            .map(|path| {
                let full = crate::record::git::place(&self.top, path);
                let meta = match crate::record::git::linked(&self.top, path) {
                    true => None,
                    false => full.symlink_metadata().ok(),
                };
                let content = match meta {
                    Some(meta) if meta.is_symlink() => Some((
                        "link",
                        crate::sha256::hex(
                            fs::read_link(&full)
                                .map_err(|e| path_failed(&full, e))?
                                .as_os_str()
                                .as_encoded_bytes(),
                        ),
                    )),
                    Some(meta) if meta.is_file() => Some((
                        if meta.permissions().mode() & 0o111 != 0 {
                            "executable"
                        } else {
                            "file"
                        },
                        crate::sha256::hex(&fs::read(&full).map_err(|e| path_failed(&full, e))?),
                    )),
                    // a submodule: its checked out commit
                    Some(_) if full.join(".git").exists() => Some((
                        "module",
                        crate::repo::open(&full)
                            .ok()
                            .and_then(|repo| Some(repo.head_id().ok()?.to_string()))
                            .unwrap_or_default(),
                    )),
                    _ => None,
                };
                let staged = index
                    .get(&(crate::record::git::name(path), 0))
                    .map(|entry| (entry.mode, entry.id.to_string()));
                Ok(json!([path, content, staged]))
            })
            .collect::<Result<_>>()?;
        let plan = json!([
            self.before.to_string(),
            self.mode != Mode::Commit,
            self.chosen,
            items,
        ]);
        Ok(crate::sha256::hex(plan.to_string().as_bytes()))
    }

    fn prepare(&mut self, paths: &[String]) -> Result<Self::Prepared> {
        // `git commit` signs here: the same refusals as for stw's own commits, before anything is written
        let signer = crate::repo::open_for_commit(&self.top)
            .map_err(|e| Refusal::failed(e.to_string()))
            .and_then(|repo| Ok(Signer::load(&repo)?))?;
        let content = if self.chosen.is_empty() {
            Content::Files
        } else {
            Content::Patches(&self.patches)
        };
        let index = CommitIndex::capture(
            &self.top,
            &self.admin,
            self.before,
            &self.original,
            paths,
            content,
        )?;
        Ok((signer, index))
    }

    fn says_the_same(&mut self) -> Result<bool> {
        let repo = crate::repo::open(&self.top).map_err(store_failed)?;
        let head = repo
            .find_commit(self.before)
            .map_err(|e| Refusal::failed(e.to_string()))?;
        let said = head
            .message_raw()
            .map_err(|e| Refusal::failed(e.to_string()))?;
        Ok(said == self.message.as_slice())
    }

    fn holds(&mut self, (_, index): &Self::Prepared, paths: &[String]) -> Result<bool> {
        let names: std::collections::BTreeSet<_> =
            paths.iter().map(|path| super::git::name(path)).collect();
        // both ways: nothing more than planned, and nothing planned left out
        if index.changed()?.iter().any(|name| !names.contains(name)) || !index.complete(paths)? {
            return Ok(false);
        }
        // parts of files are exactly the chosen patches
        if paths.is_empty() || !self.chosen.is_empty() {
            return Ok(true);
        }
        let edited = self.files.edited(&index.committed).map_err(store_failed)?;
        Ok(!edited.iter().any(|name| names.contains(name)))
    }

    fn write(&mut self, (signer, mut index): Self::Prepared) -> Result<L::Receipt> {
        let before = self.before;
        if self.mode == Mode::Amend && index.adds_nothing_to_parent_of(before)? {
            let mut failure = Refusal::new(
                "nothing-to-commit",
                "The amend would leave the commit without a change; nothing was written.",
                "stw amend --help",
            );
            failure.exit = crate::error::exit::USAGE;
            return Err(failure);
        }
        self.ledger.require_same_head()?;
        if self.mode == Mode::Reword {
            // A reword keeps the content: ask pre-commit first, so that HEAD never moves to
            // another one. `git commit` runs it a second time.
            let hook = git_runner::shared().run_sync_pin(
                &self.top,
                WorktreeOp::RewordPreCommit(index.committed.clone()),
            );
            if let Some(changes) = index.keep_changed(before)? {
                let failed = hook
                    .err()
                    .map(|error| format!(" The hook also failed: {error}"));
                return Err(hook_refusal(format!(
                    "The pre-commit hook changed the content, which a reword does not take. {changes} The Record and the files stay as they are. Use stw amend to take changes into the Record.{}",
                    failed.unwrap_or_default()
                )));
            }
            hook.map_err(|error| Refusal::failed(error.to_string()))?;
            self.ledger.require_same_head()?;
        }
        self.ledger.begin()?;
        let result = git_runner::shared().run_with_stdin(
            &self.top,
            Op::Worktree(WorktreeOp::CommitChange {
                amend: self.mode != Mode::Commit,
                message_only: self.mode == Mode::Reword,
                index: index.committed.clone(),
                sign: signer.on(),
            }),
            Some(&self.message),
        );
        let (after, branch) = self.ledger.head().inspect_err(|_| index.keep = true)?;
        // Only a hook that acts differently the second time changes anything here.
        if self.mode == Mode::Reword && !branch {
            if after == Some(before) && result.is_err() {
                if let Some(changes) = index.keep_changed(before)? {
                    self.ledger.end(None);
                    let error = result.err().map(|error| error.to_string());
                    return Err(hook_refusal(format!(
                        "A hook changed the content, which a reword does not take. {changes} The Record and the files stay as they are. Use stw amend to take changes into the Record. Git failed: {}",
                        error.unwrap_or_default()
                    )));
                }
            } else if let Some(written) = after.filter(|_| result.is_ok()) {
                // Not a commit on top, and not a HEAD that somebody else moved while Git failed.
                if index.replaced_with_other_content(before, written)? {
                    take_back(&self.top, written, before)?;
                    self.ledger.end(None);
                    let changes = index.keep_changed(before)?.unwrap_or_default();
                    let mut failure = hook_refusal(format!(
                        "A hook changed the content while Git wrote the message. HEAD was moved to {written} and is back at {before}; hooks that run after a commit, such as post-commit, have seen {written}. Compare them with git diff {before} {written}. {changes}"
                    ));
                    failure.writes.push("worktree-head");
                    return Err(failure);
                }
            }
        }
        if after != Some(before) || result.is_ok() {
            // from here on a failure leaves both indexes for the recovery
            index.keep = true;
            index.settle()?;
            index.publish()?;
        }
        self.ledger
            .end(after.filter(|after| !branch && *after != before));
        let writes = vec!["worktree-head", "index"];
        if let Err(error) = result {
            let mut failure = if after == Some(before) {
                commit_failure(&signer, &error)
            } else {
                Refusal::failed(error.to_string())
            };
            if let Some(after) = after.filter(|after| *after != before) {
                failure.message = format!("HEAD moved to {after}: {}", failure.message);
                failure.writes = writes;
            }
            return Err(failure);
        }
        let head = after.filter(|_| !branch).ok_or_else(|| {
            let mut failure =
                Refusal::failed("git commit finished but the worktree HEAD is no longer detached");
            failure.writes = writes;
            failure
        })?;
        let receipt = self.ledger.receipt(head);
        if self.mode != Mode::Reword {
            return receipt;
        }
        receipt.map_err(|mut failure| {
            let tree = |id| tree_of(&self.top, id).ok();
            // a hook put a commit on top: say that the content is no longer that of the Record
            if tree(head) != tree(before) {
                failure.message = format!(
                    "{}. A hook changed the content: see git diff {before} {head}",
                    failure.message
                );
            }
            failure
        })
    }
}

/// Why a `git commit` that left HEAD where it was failed. The signer is not started a second time to find out (it may
/// ask for a passphrase or a touch of a key), so this reads Git's own words and stays with `failed` where in doubt.
fn commit_failure(signer: &crate::commit_write::Signer, error: &git_runner::GitError) -> Refusal {
    let mut failure = Refusal::failed(error.to_string());
    if !signer.on() {
        return failure;
    }
    if matches!(error, git_runner::GitError::Timeout { .. }) {
        // a hook can hang as well: the code stays
        failure.message = format!(
            "{}; Git signs this commit, and a signer that waits for a passphrase or a touch of a key holds it up",
            failure.message
        );
        failure.next = signer.next().to_string();
        return failure;
    }
    if matches!(
        error,
        git_runner::GitError::Exit {
            code: Some(128),
            ..
        }
    ) && crate::commit_write::git_could_not_sign(&failure.message)
    {
        failure.code = "signing-failed";
        failure.message = format!(
            "the commit could not be signed; nothing was changed: {}",
            failure.message
        );
        failure.next = signer.next().to_string();
    } else {
        failure.message = format!("{} (signing was on)", failure.message);
    }
    failure
}

#[cfg(test)]
mod signing_tests {
    use super::*;

    #[test]
    fn a_commit_that_times_out_while_git_signs_names_the_signer() {
        let dir = tempfile::tempdir().unwrap();
        gix::init(dir.path()).unwrap();
        let config = dir.path().join(".git/config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str("[commit]\n\tgpgsign = true\n[gpg]\n\tformat = ssh\n");
        std::fs::write(&config, text).unwrap();
        let repo = crate::repo::open(dir.path()).unwrap();
        let signer = crate::commit_write::Signer::load(&repo)
            .ok()
            .expect("the setting is read");
        let timeout = git_runner::GitError::Timeout { secs: 120 };
        let said = commit_failure(&signer, &timeout);
        assert!(said.message.contains("signer"), "{}", said.message);
        assert_eq!((said.code, said.next.as_str()), ("failed", "ssh-add"));
    }
}
