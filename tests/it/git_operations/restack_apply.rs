//! Port of `spikes/stw/restack-apply/test-restack-apply.py`, plus the path and ref-drift cases.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

struct Repo {
    dir: tempfile::TempDir,
    repo: PathBuf,
    old: String,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "Spike Tester"]);
        git(&repo, &["config", "user.email", "spike@example.invalid"]);
        fs::write(repo.join("base"), "base\n").unwrap();
        git(&repo, &["add", "base"]);
        git(&repo, &["commit", "-qm", "base"]);
        git(&repo, &["branch", "topic"]);
        fs::write(repo.join("upstream"), "up\n").unwrap();
        git(&repo, &["add", "upstream"]);
        git(&repo, &["commit", "-qm", "up"]);
        git(&repo, &["checkout", "-q", "topic"]);
        fs::write(repo.join("topic"), "topic\n").unwrap();
        git(&repo, &["add", "topic"]);
        git(&repo, &["commit", "-qm", "topic"]);
        let old = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["checkout", "-q", "main"]);
        Repo { dir, repo, old }
    }

    fn path(&self) -> &Path {
        &self.repo
    }

    fn plan_file(&self) -> PathBuf {
        self.dir.path().join("plan")
    }

    fn git(&self, args: &[&str]) -> String {
        git(self.path(), args)
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Spike Tester")
        .env("GIT_AUTHOR_EMAIL", "spike@example.invalid")
        .env("GIT_COMMITTER_NAME", "Spike Tester")
        .env("GIT_COMMITTER_EMAIL", "spike@example.invalid")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn stw(dir: &Path, args: &[&str]) -> (i32, String, String) {
    stw_env(dir, args, &[])
}

fn stw_home(dir: &Path, args: &[&str], home: &Path) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .args(args)
        .env("HOME", home)
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_AUTHOR_NAME")
        .env_remove("GIT_AUTHOR_EMAIL")
        .env_remove("GIT_COMMITTER_NAME")
        .env_remove("GIT_COMMITTER_EMAIL")
        .output()
        .unwrap();
    (
        out.status.code().unwrap_or(1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn stw_env(dir: &Path, args: &[&str], extra: &[(&str, &str)]) -> (i32, String, String) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
    cmd.current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_AUTHOR_NAME")
        .env_remove("GIT_AUTHOR_EMAIL")
        .env_remove("GIT_COMMITTER_NAME")
        .env_remove("GIT_COMMITTER_EMAIL");
    for (k, v) in extra {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    (
        out.status.code().unwrap_or(1),
        String::from_utf8_lossy(&out.stdout).to_string(),
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

fn prepare(repo: &Repo) -> (i32, String, String) {
    let file = repo.plan_file();
    stw(
        repo.path(),
        &[
            "restack",
            "prepare",
            "topic",
            "--onto",
            "main",
            "--out",
            &file.to_string_lossy(),
        ],
    )
}

fn apply(repo: &Repo) -> (i32, String, String) {
    let file = repo.plan_file();
    stw(
        repo.path(),
        &["restack", "apply", &file.to_string_lossy(), "--yes"],
    )
}

fn undo(repo: &Repo) -> (i32, String, String) {
    let file = repo.plan_file();
    stw(
        repo.path(),
        &["restack", "undo", &file.to_string_lossy(), "--yes"],
    )
}

/// A gitlink names a commit that lives in the other repository. Apply must not
/// require that object in this one.
#[test]
fn a_gitlink_whose_commit_is_absent_does_not_block_apply() {
    let repo = Repo::new();
    let absent = "cb6edf004e1ff425f4332792d707b4f5f49f247b";
    let missing = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["cat-file", "-t", absent])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!missing.success());
    repo.git(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("160000,{absent},legacy/workharbor"),
    ]);
    repo.git(&["commit", "-qm", "record legacy/workharbor"]);
    let (code, out, err) = prepare(&repo);
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = apply(&repo);
    assert_eq!(code, 0, "{out}{err}");
    assert!(!err.contains("missing object"), "{err}");
    let new = repo.git(&["rev-parse", "topic"]);
    assert_ne!(new, repo.old);
    assert_eq!(repo.git(&["rev-parse", "HEAD:legacy/workharbor"]), absent);
    assert_eq!(
        repo.git(&["rev-parse", &format!("{new}:legacy/workharbor")]),
        absent
    );
    let (code, out, err) = undo(&repo);
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn apply_and_undo_round_trip_keeps_the_tree_and_the_backup() {
    let repo = Repo::new();
    let (code, out, err) = prepare(&repo);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("plan "), "{out}");
    assert!(out.contains("prepared refs/stw/restack-prepared/"), "{out}");
    let id = fs::read_to_string(repo.plan_file()).unwrap();
    assert_eq!(id.trim().len(), 32);
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
    let (code, out, err) = apply(&repo);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.starts_with("backup: refs/stw/backup/1/1 "), "{out}");
    let new = repo.git(&["rev-parse", "topic"]);
    assert_ne!(new, repo.old);
    assert_eq!(
        repo.git(&["rev-parse", "topic:topic"]),
        repo.git(&["rev-parse", &format!("{}:topic", repo.old)])
    );
    assert_eq!(repo.git(&["rev-parse", "refs/stw/backup/1/1"]), repo.old);
    let (code, out, err) = undo(&repo);
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("retained undo target:"), "{out}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn stale_branch_and_stale_onto_change_nothing_and_write_no_backup() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    repo.git(&["update-ref", "refs/heads/topic", "main", &repo.old]);
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("stale branch"), "{err}");
    assert_eq!(
        repo.git(&["rev-parse", "topic"]),
        repo.git(&["rev-parse", "main"])
    );
    assert_ne!(
        Command::new("git")
            .arg("-C")
            .arg(repo.path())
            .args(["show-ref", "--verify", "--quiet", "refs/stw/backup-counter"])
            .status()
            .unwrap()
            .code(),
        Some(0)
    );

    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    repo.git(&["update-ref", "refs/heads/main", &repo.old]);
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("stale onto"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn a_checked_out_branch_is_refused_for_prepare_and_apply() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "topic"]);
    let (code, _, err) = prepare(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("checked out"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);

    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    let other = repo.dir.path().join("other");
    repo.git(&["worktree", "add", "-q", &other.to_string_lossy(), "topic"]);
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("checked out"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn undo_of_a_moved_branch_leaves_the_newer_value() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    repo.git(&["update-ref", "refs/heads/topic", "main"]);
    let (code, _, err) = undo(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("moved since apply"), "{err}");
    assert_eq!(
        repo.git(&["rev-parse", "topic"]),
        repo.git(&["rev-parse", "main"])
    );
}

#[test]
fn candidate_and_backup_survive_gc() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    repo.git(&["reflog", "expire", "--expire=now", "--all"]);
    repo.git(&["gc", "--prune=now"]);
    assert_eq!(apply(&repo).0, 0);
    repo.git(&["reflog", "expire", "--expire=now", "--all"]);
    repo.git(&["gc", "--prune=now"]);
    assert_eq!(undo(&repo).0, 0);
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn a_missing_backup_refuses_undo_and_a_backup_lock_keeps_the_branch() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    let new = repo.git(&["rev-parse", "topic"]);
    repo.git(&["update-ref", "-d", "refs/stw/backup/1/1"]);
    let (code, _, err) = undo(&repo);
    assert_eq!(code, 1, "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), new);

    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    let gitdir = repo.git(&["rev-parse", "--absolute-git-dir"]);
    let lock = PathBuf::from(gitdir).join("refs/stw/backup/1/1.lock");
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    fs::write(&lock, b"").unwrap();
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 1, "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn a_conflict_or_a_merge_refuses_and_writes_nothing() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "topic"]);
    fs::write(repo.path().join("base"), "topic\n").unwrap();
    repo.git(&["add", "base"]);
    repo.git(&["commit", "-qm", "topic conflict"]);
    let tip = repo.git(&["rev-parse", "topic"]);
    repo.git(&["checkout", "-q", "main"]);
    fs::write(repo.path().join("base"), "upstream\n").unwrap();
    repo.git(&["add", "base"]);
    repo.git(&["commit", "-qm", "up conflict"]);
    let (code, _, err) = prepare(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("conflict"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), tip);
    assert!(!repo.plan_file().exists());

    let repo = Repo::new();
    repo.git(&["checkout", "-q", "topic"]);
    repo.git(&["merge", "-q", "--no-ff", "main", "-m", "merge"]);
    let tip = repo.git(&["rev-parse", "topic"]);
    repo.git(&["checkout", "-q", "main"]);
    let (code, _, err) = prepare(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("merge"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), tip);
}

#[test]
fn replay_matches_git_rebase_and_keeps_the_author() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    repo.git(&["checkout", "-q", "--detach", &repo.old]);
    repo.git(&["rebase", "main"]);
    let oracle_tree = repo.git(&["rev-parse", "HEAD^{tree}"]);
    let oracle = repo.git(&["log", "-1", "--format=%s%n%an <%ae>%n%aI", "HEAD"]);
    repo.git(&["checkout", "-q", "main"]);
    assert_eq!(apply(&repo).0, 0);
    assert_eq!(repo.git(&["rev-parse", "topic^{tree}"]), oracle_tree);
    assert_eq!(
        repo.git(&["log", "-1", "--format=%s%n%an <%ae>%n%aI", "topic"]),
        oracle
    );
    assert_eq!(
        repo.git(&["rev-parse", "topic^"]),
        repo.git(&["rev-parse", "main"])
    );
    assert_eq!(
        repo.git(&["log", "-1", "--format=%cn <%ce>", "topic"]),
        "Spike Tester <spike@example.invalid>"
    );
}

#[test]
fn an_operation_in_progress_and_a_symbolic_branch_are_refused() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    let gitdir = repo.git(&["rev-parse", "--absolute-git-dir"]);
    fs::write(
        PathBuf::from(&gitdir).join("MERGE_HEAD"),
        format!("{}\n", repo.old),
    )
    .unwrap();
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("operation in progress"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
    fs::remove_file(PathBuf::from(&gitdir).join("MERGE_HEAD")).unwrap();
    fs::create_dir(PathBuf::from(&gitdir).join("rebase-merge")).unwrap();
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 1, "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);

    let repo = Repo::new();
    repo.git(&["symbolic-ref", "refs/heads/alias", "refs/heads/topic"]);
    let (code, _, err) = stw(
        repo.path(),
        &[
            "restack",
            "prepare",
            "alias",
            "--onto",
            "main",
            "--out",
            &repo.plan_file().to_string_lossy(),
        ],
    );
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("symbolic"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn git_dir_is_refused_and_neither_repository_moves() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    let other = repo.dir.path().join("other-repo");
    let status = Command::new("cp")
        .args([
            "-a",
            &repo.path().to_string_lossy(),
            &other.to_string_lossy(),
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let (code, _, err) = stw_env(
        repo.path(),
        &[
            "restack",
            "apply",
            &repo.plan_file().to_string_lossy(),
            "--yes",
        ],
        &[
            ("GIT_DIR", &other.join(".git").to_string_lossy()),
            ("GIT_WORK_TREE", &other.to_string_lossy()),
        ],
    );
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("GIT_"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
    assert_eq!(git(&other, &["rev-parse", "topic"]), repo.old);
}

#[test]
fn undo_keeps_the_old_tip_across_the_retention_boundary() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    let new = repo.git(&["rev-parse", "topic"]);
    for n in 2..=10 {
        repo.git(&["update-ref", &format!("refs/stw/backup/{n}/1"), &new]);
    }
    let (code, _, err) = undo(&repo);
    assert_eq!(code, 0, "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
    assert_ne!(new, repo.old);
    assert_eq!(repo.git(&["rev-parse", "refs/stw/backup/11/1"]), new);
    assert_eq!(repo.git(&["rev-parse", "refs/stw/backup/11/2"]), repo.old);
    let refs = repo.git(&["for-each-ref", "--format=%(refname)", "refs/stw/backup/"]);
    assert_eq!(refs.lines().count(), 11, "{refs}");
    let gone = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["show-ref", "--verify", "--quiet", "refs/stw/backup/1/1"])
        .status()
        .unwrap();
    assert!(!gone.success());
}

#[test]
fn a_foreign_committer_is_replaced_by_the_configured_identity() {
    let repo = Repo::new();
    let raw = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["cat-file", "commit", &repo.old])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap()
        .stdout;
    let mut out = Vec::new();
    for line in raw.split_inclusive(|b| *b == b'\n') {
        if line.starts_with(b"committer ") {
            out.extend_from_slice(
                b"committer Foreign Source <foreign@example.invalid> 1600000000 +0000\n",
            );
        } else {
            out.extend_from_slice(line);
        }
    }
    let mut written = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["hash-object", "-t", "commit", "-w", "--stdin"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        written.stdin.take().unwrap().write_all(&out).unwrap();
    }
    let done = written.wait_with_output().unwrap();
    assert!(done.status.success());
    let old = String::from_utf8(done.stdout).unwrap();
    let old = old.trim();
    repo.git(&["update-ref", "refs/heads/topic", old, &repo.old]);
    let author = repo.git(&["log", "-1", "--format=%an <%ae>%n%aI", old]);
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    assert_eq!(
        repo.git(&["log", "-1", "--format=%an <%ae>%n%aI", "topic"]),
        author
    );
    assert_eq!(
        repo.git(&["log", "-1", "--format=%cn <%ce>", "topic"]),
        "Spike Tester <spike@example.invalid>"
    );
}

#[test]
fn a_missing_blob_is_refused_before_the_backup_counter_exists() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    let blob = repo.git(&["rev-parse", &format!("{}:topic", repo.old)]);
    let gitdir = repo.git(&["rev-parse", "--absolute-git-dir"]);
    let path = PathBuf::from(gitdir)
        .join("objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    fs::remove_file(&path).unwrap();
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("missing object"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
    let counter = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["show-ref", "--verify", "--quiet", "refs/stw/backup-counter"])
        .status()
        .unwrap();
    assert!(!counter.success());
}

#[test]
fn the_counter_has_no_forced_reflog_but_the_branch_and_backup_do() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    let gitdir = PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
    let branch_log = gitdir.join("logs/refs/heads/topic");
    fs::remove_file(&branch_log).unwrap();
    assert_eq!(apply(&repo).0, 0);
    assert!(!gitdir.join("logs/refs/stw/backup-counter").exists());
    assert!(gitdir.join("logs/refs/stw/backup/1/1").is_file());
    assert!(branch_log.is_file());
}

#[test]
fn a_failed_refs_log_is_reported_and_the_branch_still_moves() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    let gitdir =
        PathBuf::from(repo.git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]));
    let log = gitdir.join("stw/oplog/refs.log");
    if log.is_file() {
        fs::remove_file(&log).unwrap();
    }
    fs::create_dir_all(&log).unwrap();
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("was not written"), "{err}");
    let errors = fs::read_to_string(gitdir.join("stw/oplog/errors.log")).unwrap();
    assert!(errors.contains("write-failed"), "{errors}");
    assert_ne!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn a_plan_file_is_not_overwritten_and_a_used_plan_is_not_applied_again() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    let body = fs::read_to_string(repo.plan_file()).unwrap();
    let (code, _, err) = prepare(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("plan file failed"), "{err}");
    assert_eq!(fs::read_to_string(repo.plan_file()).unwrap(), body);
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
    assert_eq!(apply(&repo).0, 0);
    let new = repo.git(&["rev-parse", "topic"]);
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("stale branch"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), new);
}

#[test]
fn a_deleted_branch_is_refused_and_the_same_value_recreated_still_applies() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    repo.git(&["update-ref", "-d", "refs/heads/topic"]);
    let (code, _, err) = apply(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("missing ref"), "{err}");

    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    repo.git(&["update-ref", "-d", "refs/heads/topic"]);
    repo.git(&["update-ref", "refs/heads/topic", &repo.old]);
    assert_eq!(apply(&repo).0, 0);
    assert_ne!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn paths_with_spaces_non_ascii_a_leading_dash_and_quotes_are_replayed() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "topic"]);
    for name in ["my file.txt", "café.txt", "-dash.txt", "say\"hi\".txt"] {
        fs::write(repo.path().join(name), b"x\n").unwrap();
        repo.git(&["add", "--", name]);
    }
    repo.git(&["commit", "-qm", "odd paths"]);
    repo.git(&["checkout", "-q", "main"]);
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    let listed = Command::new("git")
        .arg("-C")
        .arg(repo.path())
        .args(["ls-tree", "-r", "-z", "--name-only", "topic"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(listed.status.success());
    let names = String::from_utf8(listed.stdout).unwrap();
    for name in ["my file.txt", "café.txt", "-dash.txt", "say\"hi\".txt"] {
        assert!(names.split('\0').any(|l| l == name), "{names:?}");
    }
}

#[test]
fn a_symlink_and_the_executable_bit_survive_the_replay() {
    let repo = Repo::new();
    repo.git(&["checkout", "-q", "topic"]);
    fs::write(repo.path().join("run"), b"#!/bin/sh\n").unwrap();
    repo.git(&["add", "run"]);
    repo.git(&["update-index", "--chmod=+x", "run"]);
    std::os::unix::fs::symlink("run", repo.path().join("link")).unwrap();
    repo.git(&["add", "link"]);
    repo.git(&["commit", "-qm", "modes"]);
    repo.git(&["checkout", "-qf", "main"]);
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    let tree = repo.git(&["ls-tree", "topic"]);
    assert!(
        tree.contains("100755 blob") && tree.contains("run"),
        "{tree}"
    );
    assert!(
        tree.contains("120000 blob") && tree.contains("link"),
        "{tree}"
    );
}

#[test]
fn home_config_and_hooks_do_not_affect_the_replay() {
    let repo = Repo::new();
    let home = repo.dir.path().join("home");
    fs::create_dir_all(home.join("hooks")).unwrap();
    let marker = repo.dir.path().join("hook-ran");
    fs::write(
        home.join("hooks/post-rewrite"),
        format!("#!/bin/sh\necho ran >> {}\n", marker.display()),
    )
    .unwrap();
    fs::write(
        home.join("hooks/reference-transaction"),
        format!("#!/bin/sh\necho ran >> {}\n", marker.display()),
    )
    .unwrap();
    Command::new("chmod")
        .args(["+x", &home.join("hooks/post-rewrite").to_string_lossy()])
        .status()
        .unwrap();
    Command::new("chmod")
        .args([
            "+x",
            &home.join("hooks/reference-transaction").to_string_lossy(),
        ])
        .status()
        .unwrap();
    // `commit.gpgsign` of the config is followed: the key of this HOME signs
    let key = home.join("key");
    let made = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    fs::write(
        home.join(".gitconfig"),
        format!("[diff]\n\texternal = /bin/false\n[rebase]\n\tinstructionFormat = BROKEN %s\n[core]\n\thooksPath = {}\n\tautocrlf = true\n[commit]\n\tgpgsign = true\n[gpg]\n\tformat = ssh\n[user]\n\tsigningkey = {}\n[rerere]\n\tenabled = true\n[apply]\n\twhitespace = error\n", home.join("hooks").display(), key.display()),
    )
    .unwrap();
    let file = repo.plan_file();
    let (code, out, err) = stw_home(
        repo.path(),
        &[
            "restack",
            "prepare",
            "topic",
            "--onto",
            "main",
            "--out",
            &file.to_string_lossy(),
        ],
        &home,
    );
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = stw_home(
        repo.path(),
        &["restack", "apply", &file.to_string_lossy(), "--yes"],
        &home,
    );
    assert_eq!(code, 0, "{out}{err}");
    assert!(!marker.exists());
    assert!(repo
        .git(&["cat-file", "commit", "topic"])
        .contains("\ngpgsig "));
    assert_eq!(
        repo.git(&["rev-parse", "topic:topic"]),
        repo.git(&["rev-parse", &format!("{}:topic", repo.old)])
    );
}

#[test]
fn json_names_the_command_and_a_missing_yes_is_usage() {
    let repo = Repo::new();
    let file = repo.plan_file();
    let (code, out, err) = stw(
        repo.path(),
        &[
            "restack",
            "prepare",
            "--json",
            "topic",
            "--onto",
            "main",
            "--out",
            &file.to_string_lossy(),
        ],
    );
    assert_eq!(code, 0, "{out}{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["schema_version"], 1);
    assert_eq!(v["command"], "restack prepare");
    assert_eq!(v["outcome"], "ok");
    let (code, out, err) = stw(
        repo.path(),
        &[
            "restack",
            "apply",
            "--json",
            &file.to_string_lossy(),
            "--yes",
        ],
    );
    assert_eq!(code, 0, "{out}{err}");
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["command"], "restack apply");
    assert_eq!(v["schema_version"], 1);
    let (code, _, _) = stw(repo.path(), &["restack", "undo", &file.to_string_lossy()]);
    assert_eq!(code, 2);
    let repo = Repo::new();
    let file = repo.plan_file();
    let (code, _, err) = stw(
        repo.path(),
        &[
            "restack",
            "prepare",
            "topic",
            "main",
            &file.to_string_lossy(),
        ],
    );
    assert_eq!(code, 2, "{err}");
    assert!(!file.exists());
    assert!(repo
        .git(&["for-each-ref", "refs/stw/restack-prepared"])
        .is_empty());
}

#[test]
fn a_branch_name_with_a_space_is_refused_and_a_non_ascii_name_is_accepted() {
    let repo = Repo::new();
    let (code, _, err) = stw(
        repo.path(),
        &[
            "restack",
            "prepare",
            "my branch",
            "--onto",
            "main",
            "--out",
            &repo.plan_file().to_string_lossy(),
        ],
    );
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("refused"), "{err}");
    repo.git(&["branch", "töpíc", "topic"]);
    let (code, out, err) = stw(
        repo.path(),
        &[
            "restack",
            "prepare",
            "töpíc",
            "--onto",
            "main",
            "--out",
            &repo.dir.path().join("plan-unicode").to_string_lossy(),
        ],
    );
    assert_eq!(code, 0, "{out}{err}");
    assert!(out.contains("refs/heads/töpíc"), "{out}");
}

/// A repository whose work tree is the temp directory itself, so the plan file can sit beside it
/// without being a second checkout.
struct Flat {
    dir: tempfile::TempDir,
    old: String,
}

impl Flat {
    fn new() -> Flat {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.name", "Spike Tester"]);
        git(&repo, &["config", "user.email", "spike@example.invalid"]);
        fs::write(repo.join("base"), "base\n").unwrap();
        git(&repo, &["add", "base"]);
        git(&repo, &["commit", "-qm", "base"]);
        git(&repo, &["branch", "topic"]);
        fs::write(repo.join("upstream"), "up\n").unwrap();
        git(&repo, &["add", "upstream"]);
        git(&repo, &["commit", "-qm", "up"]);
        git(&repo, &["checkout", "-q", "topic"]);
        fs::write(repo.join("topic"), "topic\n").unwrap();
        git(&repo, &["add", "topic"]);
        git(&repo, &["commit", "-qm", "topic"]);
        let old = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["checkout", "-q", "main"]);
        Flat { dir, old }
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn plan(&self) -> PathBuf {
        self.dir.path().join("plan")
    }
}

#[test]
fn a_branch_moved_during_the_transaction_keeps_the_winner_and_the_backup() {
    let fix = Flat::new();
    stw::restack_apply::prepare(&fix.path(), "topic", "main", &fix.plan()).unwrap();
    let winner = git(&fix.path(), &["rev-parse", "main"]);
    let err = stw::restack_apply::apply_hooked(
        &fix.path(),
        &fix.plan(),
        &mut || {
            git(&fix.path(), &["update-ref", "refs/heads/topic", &winner]);
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.code, "outcome-unknown");
    assert!(err.message.contains("outcome unknown"), "{}", err.message);
    assert!(err.message.contains("may remain"), "{}", err.message);
    assert_eq!(git(&fix.path(), &["rev-parse", "topic"]), winner);
    assert_eq!(
        git(&fix.path(), &["rev-parse", "refs/stw/backup/1/1"]),
        fix.old
    );
}

#[test]
fn an_onto_moved_during_the_transaction_does_not_move_the_branch() {
    let fix = Flat::new();
    stw::restack_apply::prepare(&fix.path(), "topic", "main", &fix.plan()).unwrap();
    let err = stw::restack_apply::apply_hooked(
        &fix.path(),
        &fix.plan(),
        &mut || {
            git(&fix.path(), &["update-ref", "refs/heads/main", &fix.old]);
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.code, "outcome-unknown");
    assert_eq!(git(&fix.path(), &["rev-parse", "topic"]), fix.old);
    assert_eq!(
        git(&fix.path(), &["rev-parse", "refs/stw/backup/1/1"]),
        fix.old
    );
    assert_eq!(git(&fix.path(), &["rev-parse", "main"]), fix.old);
}

#[test]
fn a_symbolic_replacement_is_not_followed() {
    let fix = Flat::new();
    stw::restack_apply::prepare(&fix.path(), "topic", "main", &fix.plan()).unwrap();
    git(&fix.path(), &["branch", "victim", &fix.old]);
    let err = stw::restack_apply::apply_hooked(
        &fix.path(),
        &fix.plan(),
        &mut || {
            git(
                &fix.path(),
                &["symbolic-ref", "refs/heads/topic", "refs/heads/victim"],
            );
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.code, "outcome-unknown");
    assert_eq!(
        git(&fix.path(), &["symbolic-ref", "refs/heads/topic"]),
        "refs/heads/victim"
    );
    assert_eq!(git(&fix.path(), &["rev-parse", "victim"]), fix.old);
}

#[test]
fn a_symbolic_onto_is_not_replaced_by_a_direct_update() {
    let fix = Flat::new();
    stw::restack_apply::prepare(&fix.path(), "topic", "main", &fix.plan()).unwrap();
    let main = git(&fix.path(), &["rev-parse", "main"]);
    git(&fix.path(), &["branch", "victim", &main]);
    let err = stw::restack_apply::apply_hooked(
        &fix.path(),
        &fix.plan(),
        &mut || {
            git(
                &fix.path(),
                &["symbolic-ref", "refs/heads/main", "refs/heads/victim"],
            );
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.code, "outcome-unknown");
    assert_eq!(
        git(&fix.path(), &["symbolic-ref", "refs/heads/main"]),
        "refs/heads/victim"
    );
    assert_eq!(git(&fix.path(), &["rev-parse", "topic"]), fix.old);
}

#[test]
fn an_error_after_the_commit_reports_unknown_and_undo_still_works() {
    let fix = Flat::new();
    stw::restack_apply::prepare(&fix.path(), "topic", "main", &fix.plan()).unwrap();
    let err = stw::restack_apply::apply_hooked(&fix.path(), &fix.plan(), &mut || {}, &mut || {
        Err("interrupted after commit".into())
    })
    .unwrap_err();
    assert!(err.message.contains("outcome unknown"), "{}", err.message);
    assert_ne!(git(&fix.path(), &["rev-parse", "topic"]), fix.old);
    stw::restack_apply::undo(&fix.path(), &fix.plan()).unwrap();
    assert_eq!(git(&fix.path(), &["rev-parse", "topic"]), fix.old);
}

#[test]
fn a_prepared_record_changed_during_the_transaction_does_not_move_the_branch() {
    let fix = Flat::new();
    stw::restack_apply::prepare(&fix.path(), "topic", "main", &fix.plan()).unwrap();
    let prepared = git(
        &fix.path(),
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/stw/restack-prepared",
        ],
    );
    let err = stw::restack_apply::apply_hooked(
        &fix.path(),
        &fix.plan(),
        &mut || {
            git(&fix.path(), &["update-ref", &prepared, &fix.old]);
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.code, "outcome-unknown");
    assert_eq!(git(&fix.path(), &["rev-parse", "topic"]), fix.old);
}

#[test]
fn a_retained_tip_changed_during_the_undo_transaction_does_not_move_the_branch() {
    let fix = Flat::new();
    stw::restack_apply::prepare(&fix.path(), "topic", "main", &fix.plan()).unwrap();
    stw::restack_apply::apply(&fix.path(), &fix.plan()).unwrap();
    let new = git(&fix.path(), &["rev-parse", "topic"]);
    let err = stw::restack_apply::undo_hooked(
        &fix.path(),
        &fix.plan(),
        &mut || {
            git(&fix.path(), &["update-ref", "refs/stw/backup/2/2", &new]);
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert_eq!(err.code, "outcome-unknown");
    assert_eq!(git(&fix.path(), &["rev-parse", "topic"]), new);
}

#[test]
fn a_failure_after_the_backup_leaves_the_counter_and_the_backup() {
    let fix = Flat::new();
    stw::restack_apply::prepare(&fix.path(), "topic", "main", &fix.plan()).unwrap();
    let err = stw::restack_apply::apply_hooked(
        &fix.path(),
        &fix.plan(),
        &mut || {
            git(&fix.path(), &["checkout", "-q", "topic"]);
        },
        &mut || Ok(()),
    )
    .unwrap_err();
    assert!(err.message.contains("may remain"), "{}", err.message);
    assert_eq!(git(&fix.path(), &["rev-parse", "topic"]), fix.old);
    assert_eq!(
        git(&fix.path(), &["rev-parse", "refs/stw/backup/1/1"]),
        fix.old
    );
    assert!(
        git(
            &fix.path(),
            &["rev-parse", "--verify", "refs/stw/backup-counter"]
        )
        .len()
            >= 40
    );
}

#[test]
fn a_user_config_identity_is_enough_and_an_author_override_is_refused() {
    let repo = Repo::new();
    repo.git(&["config", "--unset", "user.name"]);
    repo.git(&["config", "--unset", "user.email"]);
    let home = repo.dir.path().join("home");
    fs::create_dir(&home).unwrap();
    fs::write(
        home.join(".gitconfig"),
        "[user]\n\tname = Home Tester\n\temail = home@example.invalid\n",
    )
    .unwrap();
    let file = repo.plan_file();
    let (code, out, err) = stw_home(
        repo.path(),
        &[
            "restack",
            "prepare",
            "topic",
            "--onto",
            "main",
            "--out",
            &file.to_string_lossy(),
        ],
        &home,
    );
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = stw_home(
        repo.path(),
        &["restack", "apply", &file.to_string_lossy(), "--yes"],
        &home,
    );
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(
        repo.git(&["log", "-1", "--format=%cn <%ce>", "topic"]),
        "Home Tester <home@example.invalid>"
    );

    let overridden = Repo::new();
    overridden.git(&["config", "--unset", "user.name"]);
    overridden.git(&["config", "--unset", "user.email"]);
    let home = overridden.dir.path().join("home");
    fs::create_dir(&home).unwrap();
    fs::write(
        home.join(".gitconfig"),
        "[user]\n\tname = Home Tester\n\temail = home@example.invalid\n[author]\n\tname = Other\n\temail = other@example.invalid\n",
    )
    .unwrap();
    let file = overridden.plan_file();
    let (code, out, err) = stw_home(
        overridden.path(),
        &[
            "restack",
            "prepare",
            "topic",
            "--onto",
            "main",
            "--out",
            &file.to_string_lossy(),
        ],
        &home,
    );
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("identity"), "{out}{err}");
    assert!(!file.exists());
}

#[test]
fn an_upstream_branch_prepares_and_a_range_diff_failure_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.name", "Spike Tester"]);
    git(&repo, &["config", "user.email", "spike@example.invalid"]);
    fs::write(repo.join("base"), "base\n").unwrap();
    git(&repo, &["add", "base"]);
    git(&repo, &["commit", "-qm", "base"]);
    git(&repo, &["branch", "topic"]);
    fs::write(repo.join("more"), "more\n").unwrap();
    git(&repo, &["add", "more"]);
    git(&repo, &["commit", "-qm", "more"]);
    let plan = dir.path().join("plan");
    let (code, out, err) = stw(
        &repo,
        &[
            "restack",
            "prepare",
            "topic",
            "--onto",
            "main",
            "--out",
            &plan.to_string_lossy(),
        ],
    );
    assert_eq!(code, 0, "{out}{err}");
    assert!(!err.contains("does not know an option"), "{out}{err}");
    assert!(plan.is_file());
    assert!(out.contains("plan "));

    let repo = Repo::new();
    let bindir = repo.dir.path().join("bin");
    fs::create_dir(&bindir).unwrap();
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    fs::write(
        bindir.join("git"),
        format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then exec {real} \"$@\"; fi\nfor arg in \"$@\"; do\n  if [ \"$arg\" = range-diff ]; then echo range-diff refused >&2; exit 1; fi\ndone\nexec {real} \"$@\"\n",
            real = real.trim()
        ),
    )
    .unwrap();
    Command::new("chmod")
        .args(["+x", &bindir.join("git").to_string_lossy()])
        .status()
        .unwrap();
    let path = format!("{}:{}", bindir.display(), std::env::var("PATH").unwrap());
    let file = repo.plan_file();
    let (code, out, err) = stw_env(
        repo.path(),
        &[
            "restack",
            "prepare",
            "topic",
            "--onto",
            "main",
            "--out",
            &file.to_string_lossy(),
        ],
        &[("PATH", &path)],
    );
    assert_eq!(code, 1, "{out}{err}");
    assert!(format!("{out}{err}").contains("range-diff"), "{out}{err}");
    assert!(!file.exists(), "{out}{err}");
    assert!(
        repo.git(&["for-each-ref", "refs/stw/restack-prepared"])
            .is_empty(),
        "{out}{err}"
    );
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn apply_after_undo_is_refused_and_the_receipt_stays() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    let id = fs::read_to_string(repo.plan_file()).unwrap();
    let applied = format!("refs/stw/restack-applied/{}", id.trim());
    let receipt = repo.git(&["rev-parse", &applied]);
    assert_eq!(undo(&repo).0, 0);
    assert_eq!(repo.git(&["rev-parse", &applied]), receipt);
    let (code, out, err) = apply(&repo);
    assert_eq!(code, 1, "{out}{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
    assert_eq!(repo.git(&["rev-parse", &applied]), receipt);
}

fn backup_refs(repo: &Repo) -> String {
    repo.git(&[
        "for-each-ref",
        "--format=%(refname) %(objectname)",
        "refs/stw/backup",
    ])
}

#[test]
fn apply_after_undo_is_refused_before_a_backup_is_taken() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    assert_eq!(undo(&repo).0, 0);
    let refs = backup_refs(&repo);
    let (code, out, err) = apply(&repo);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("already applied"), "{err}");
    assert!(!err.contains("outcome unknown"), "{err}");
    assert_eq!(backup_refs(&repo), refs, "a refused apply takes no backup");
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn an_unknown_outcome_is_reported_as_unknown_in_json() {
    let fix = Flat::new();
    stw::restack_apply::prepare(&fix.path(), "topic", "main", &fix.plan()).unwrap();
    let err = stw::restack_apply::apply_hooked(&fix.path(), &fix.plan(), &mut || {}, &mut || {
        Err("interrupted after commit".into())
    })
    .unwrap_err();
    let json = err.to_json("restack apply");
    assert_eq!(json["outcome"], "unknown", "{json}");
    assert_eq!(json["error"]["code"], "outcome-unknown", "{json}");
    let refused = stw::restack_apply::apply(&fix.path(), &fix.plan()).unwrap_err();
    assert_eq!(refused.to_json("restack apply")["outcome"], "refused");
}

#[test]
fn an_existing_out_file_is_refused_before_any_ref_or_record_is_written() {
    let repo = Repo::new();
    fs::write(repo.plan_file(), "keep\n").unwrap();
    let (code, out, err) = prepare(&repo);
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("plan file failed"), "{err}");
    assert_eq!(fs::read_to_string(repo.plan_file()).unwrap(), "keep\n");
    assert_eq!(
        repo.git(&["for-each-ref", "refs/stw/restack-prepared"]),
        "",
        "no orphan prepared ref"
    );
}

#[test]
fn a_late_prepare_ref_failure_removes_the_plan_file() {
    let repo = Repo::new();
    // A ref occupying the namespace prevents creation of its child, after the plan file was created.
    let prefix = "refs/stw/restack-prepared";
    repo.git(&["update-ref", prefix, "main"]);
    let before = repo.git(&["for-each-ref", prefix]);
    let err =
        stw::restack_apply::prepare(repo.path(), "topic", "main", &repo.plan_file()).unwrap_err();
    assert_eq!(err.code, "prepared-ref", "{err:?}");
    assert!(
        !repo.plan_file().exists(),
        "a late failure must remove the plan file"
    );
    assert_eq!(repo.git(&["for-each-ref", prefix]), before);
    assert_eq!(repo.git(&["rev-parse", "topic"]), repo.old);
}

#[test]
fn a_changed_backup_refuses_undo_and_leaves_the_branch() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    let new = repo.git(&["rev-parse", "topic"]);
    let other = repo.git(&["rev-parse", "main"]);
    repo.git(&["update-ref", "refs/stw/backup/1/1", &other]);
    let (code, _, err) = undo(&repo);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("retained backup missing or changed"), "{err}");
    assert_eq!(repo.git(&["rev-parse", "topic"]), new);
}

#[test]
fn undo_keeps_the_new_tip_in_its_own_backup() {
    let repo = Repo::new();
    assert_eq!(prepare(&repo).0, 0);
    assert_eq!(apply(&repo).0, 0);
    let new = repo.git(&["rev-parse", "topic"]);
    let (code, out, err) = undo(&repo);
    assert_eq!(code, 0, "{out}{err}");
    let refs = backup_refs(&repo);
    assert!(
        refs.lines()
            .any(|line| line.contains("/2/1 ") && line.ends_with(&format!(" {new}"))),
        "the backup /1 of the undo run must hold the new tip: {refs}"
    );
}

#[test]
fn author_and_committer_environment_does_not_reach_the_replayed_commit() {
    let repo = Repo::new();
    let file = repo.plan_file();
    let env = [
        ("GIT_AUTHOR_NAME", "Env Author"),
        ("GIT_AUTHOR_EMAIL", "env-author@example.invalid"),
        ("GIT_COMMITTER_NAME", "Env Committer"),
        ("GIT_COMMITTER_EMAIL", "env-committer@example.invalid"),
    ];
    let (code, out, err) = stw_env(
        repo.path(),
        &[
            "restack",
            "prepare",
            "topic",
            "--onto",
            "main",
            "--out",
            &file.to_string_lossy(),
        ],
        &env,
    );
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = stw_env(
        repo.path(),
        &["restack", "apply", &file.to_string_lossy(), "--yes"],
        &env,
    );
    assert_eq!(code, 0, "{out}{err}");
    assert_eq!(
        repo.git(&["log", "-1", "--format=%an <%ae> | %cn <%ce>", "topic"]),
        "Spike Tester <spike@example.invalid> | Spike Tester <spike@example.invalid>"
    );
}

fn bare_clone(repo: &Repo) -> PathBuf {
    let bare = repo.dir.path().join("bare.git");
    git(
        repo.dir.path(),
        &[
            "clone",
            "-q",
            "--bare",
            &repo.path().to_string_lossy(),
            &bare.to_string_lossy(),
        ],
    );
    git(&bare, &["config", "user.name", "Spike Tester"]);
    git(&bare, &["config", "user.email", "spike@example.invalid"]);
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/topic"]);
    bare
}

fn bare_prepare_apply(bare: &Path, plan: &Path) -> Result<String, String> {
    stw::restack_apply::prepare(bare, "topic", "main", plan).map_err(|e| e.message)?;
    stw::restack_apply::apply(bare, plan)
        .map(|r| r.text)
        .map_err(|e| e.message)
}

#[test]
fn a_bare_repository_head_branch_without_a_worktree_is_moved() {
    let repo = Repo::new();
    let bare = bare_clone(&repo);
    let old = git(&bare, &["rev-parse", "topic"]);
    let plan = repo.dir.path().join("bare-plan");
    let out = bare_prepare_apply(&bare, &plan);
    assert!(out.is_ok(), "{out:?}");
    let new = git(&bare, &["rev-parse", "topic"]);
    assert_ne!(new, old);
    assert_eq!(git(&bare, &["rev-parse", "refs/stw/backup/1/1"]), old);
    let log = fs::read_to_string(bare.join("stw/oplog/refs.log")).unwrap();
    assert!(
        log.lines().any(|line| {
            line.split('\t').skip(1).eq([
                old.as_str(),
                new.as_str(),
                "refs/heads/topic",
                "stw",
                "main",
            ])
        }),
        "bare branch update missing from its own oplog: {log}"
    );
}

#[test]
fn a_bare_repository_branch_with_a_linked_worktree_is_refused() {
    let repo = Repo::new();
    let bare = bare_clone(&repo);
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let old = git(&bare, &["rev-parse", "topic"]);
    let wt = repo.dir.path().join("bare-wt");
    git(
        &bare,
        &["worktree", "add", "-q", &wt.to_string_lossy(), "topic"],
    );
    let plan = repo.dir.path().join("bare-plan");
    let err = bare_prepare_apply(&bare, &plan).unwrap_err();
    assert!(err.contains("checked out"), "{err}");
    assert_eq!(git(&bare, &["rev-parse", "topic"]), old);
}
