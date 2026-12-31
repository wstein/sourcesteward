#[path = "common/isolate.rs"]
mod isolate;
use std::process::Command;

struct Repo(std::path::PathBuf, #[allow(dead_code)] tempfile::TempDir);
impl Repo {
    fn git(&self, args: &[&str]) -> String {
        let out = Command::new("git")
            .current_dir(self.0.as_path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out);
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
        cmd.current_dir(self.0.as_path())
            .env("STW_ACTOR", "starter")
            .args(args);
        cmd
    }
    fn run(&self, args: &[&str]) -> String {
        let out = self.cmd(args).output().unwrap();
        assert!(out.status.success(), "{:?}", out);
        String::from_utf8(out.stdout).unwrap().trim().into()
    }
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let r = Self(temp.path().join("repo"), temp);
        std::fs::create_dir(&r.0).unwrap();
        r.git(&["init", "-b", "main"]);
        r.git(&["config", "user.name", "Example"]);
        r.git(&["config", "user.email", "example@example.test"]);
        r.git(&["commit", "--allow-empty", "-m", "first"]);
        r.run(&["init"]);
        r
    }
}

#[test]
fn finish_preserves_external_git_work_and_save_is_idempotent() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "finish"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "external"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let refused = repo
        .cmd(&["task", "finish"])
        .env("STW_ACTOR", "other")
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
    repo.run(&["task", "finish"]);
    let admin = std::path::PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
    assert!(!admin.join("stw-task-binding").exists());
    assert!(!repo
        .cmd(&["commit", "-m", "after finish"])
        .output()
        .unwrap()
        .status
        .success());
    repo.0 = main;
    let claim = format!("refs/stw/v2/state:claims/{task}.json");
    assert!(!Command::new("git")
        .current_dir(&repo.0)
        .args(["cat-file", "-e", &claim])
        .output()
        .unwrap()
        .status
        .success());
    let first = repo.run(&["task", "save", &task]);
    let second = repo.run(&["task", "save", &task]);
    let short = repo.run(&["save", &task]);
    assert_eq!(first, second);
    assert_eq!(first, short);
    assert!(first.contains(&task));
    repo.git(&["gc", "--prune=now"]);
    repo.git(&["cat-file", "-e", &head]);
}

#[test]
fn finish_without_records_requires_explicit_no_change() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "empty"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    let before = repo.git(&["rev-parse", "HEAD"]);
    assert!(!repo
        .cmd(&["task", "finish"])
        .output()
        .unwrap()
        .status
        .success());
    repo.run(&["task", "finish", "--no-change"]);
    assert_eq!(before, repo.git(&["rev-parse", "HEAD"]));
}

#[test]
fn finish_and_save_can_be_combined() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "combined"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let result = repo.run(&["task", "finish", "--save"]);
    assert!(result.contains(&task));
}

#[test]
fn save_requires_a_finished_task_owned_by_the_caller() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "owned"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    assert!(!repo
        .cmd(&["task", "save", &task])
        .output()
        .unwrap()
        .status
        .success());
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    repo.run(&["task", "finish"]);
    repo.0 = main;
    assert!(!repo
        .cmd(&["task", "save", &task])
        .env("STW_ACTOR", "other")
        .output()
        .unwrap()
        .status
        .success());
    repo.run(&["task", "save", &task]);
}

#[test]
fn save_refuses_a_planned_task_without_a_finish() {
    let repo = Repo::new();
    let task = repo.run(&["task", "create", "planned"]);
    let before = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    assert!(!repo
        .cmd(&["task", "save", &task])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(before, repo.git(&["rev-parse", "refs/stw/v2/state"]));
}

#[test]
fn finish_refuses_dirty_work_without_changing_the_task() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "dirty"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    std::fs::write(repo.0.join("untracked"), "keep this").unwrap();
    let before = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    assert!(!repo
        .cmd(&["task", "finish"])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(before, repo.git(&["rev-parse", "refs/stw/v2/state"]));
    assert_eq!(
        std::fs::read_to_string(repo.0.join("untracked")).unwrap(),
        "keep this"
    );
}

#[test]
fn finish_recovers_a_native_commit_interrupted_before_task_record() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "interrupted"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    std::fs::write(repo.0.join("file"), "preserve me").unwrap();
    repo.git(&["add", "file"]);
    let killed = repo
        .cmd(&["commit", "-m", "work"])
        .env("STW_UNDO_KILL_AT", "before-task-record")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.run(&["task", "finish", "--save"]);
    assert_eq!(head, repo.git(&["rev-parse", "HEAD"]));
    assert_eq!(
        std::fs::read_to_string(repo.0.join("file")).unwrap(),
        "preserve me"
    );
}

#[test]
fn concurrent_saves_return_the_same_revision_without_duplicates() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "concurrent"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    repo.run(&["task", "finish"]);
    repo.0 = main;
    let first = repo
        .cmd(&["task", "save", &task])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let second = repo
        .cmd(&["task", "save", &task])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let a = first.wait_with_output().unwrap();
    let b = second.wait_with_output().unwrap();
    assert!(a.status.success() && b.status.success(), "{a:?} {b:?}");
    assert_eq!(a.stdout, b.stdout);
    assert_eq!(repo.run(&["task", "save", &task]), format!("{task}/1"));
}

#[test]
fn no_change_finish_and_save_does_not_create_a_revision() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "empty"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    let result = repo.run(&["task", "finish", "--no-change", "--save"]);
    assert!(result.contains("no change"), "{result}");
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    assert_eq!(repo.run(&["task", "save", &task]), result);
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert!(!Command::new("git")
        .current_dir(&repo.0)
        .args([
            "cat-file",
            "-e",
            &format!("refs/stw/v2/state:revisions/{task}")
        ])
        .output()
        .unwrap()
        .status
        .success());
}

#[test]
fn a_killed_finish_can_be_saved_without_repeating_the_finish() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "interrupted finish"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let killed = repo
        .cmd(&["task", "finish", "--save"])
        .env("STW_UNDO_KILL_AT", "after-task-finish")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    assert_eq!(head, repo.git(&["rev-parse", "HEAD"]));
    let admin = std::path::PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
    repo.0 = main;
    assert_eq!(repo.run(&["task", "save", &task]), format!("{task}/1"));
    assert!(
        !admin.join("HEAD.lock").exists(),
        "HEAD lock left after recovery"
    );
    assert!(
        !admin.join("index.lock").exists(),
        "index lock left after recovery"
    );
    assert_eq!(repo.run(&["task", "save", &task]), format!("{task}/1"));
}

fn forge_finished(
    repo: &Repo,
    task: &str,
    change: impl FnOnce(&mut stw::task_storage::Task, &mut serde_json::Value),
) -> String {
    use stw::task_storage::{Document, Entry};
    let task_path = format!("tasks/{}/{task}.cbor", &task[..2]);
    let files = repo.git(&["ls-tree", "-r", "--name-only", "refs/stw/v2/state"]);
    let event_path = files
        .lines()
        .find(|line| line.starts_with(&format!("finished/{task}/events/")))
        .unwrap();
    let get = |path: &str| {
        Command::new("git")
            .current_dir(&repo.0)
            .args(["show", &format!("refs/stw/v2/state:{path}")])
            .output()
            .unwrap()
            .stdout
    };
    let raw = get(&task_path);
    let Entry::Task(mut stored) = Document::read(&raw).unwrap().entry().unwrap().clone() else {
        panic!("expected Task")
    };
    let mut event: serde_json::Value = serde_json::from_slice(&get(event_path)).unwrap();
    change(&mut stored, &mut event);
    let task_bytes = Entry::Task(stored).bytes().unwrap();
    let event_bytes = serde_json::to_vec(&event).unwrap();
    let index = repo.1.path().join("fake-state-index");
    let git_index = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&repo.0)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", "refs/stw/v2/state"]);
    for (number, (path, data)) in [(task_path.as_str(), task_bytes), (event_path, event_bytes)]
        .into_iter()
        .enumerate()
    {
        let file = repo.1.path().join(format!("object-{number}"));
        std::fs::write(&file, data).unwrap();
        let oid = repo.git(&["hash-object", "-w", file.to_str().unwrap()]);
        git_index(&[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("100644,{oid},{path}"),
        ]);
    }
    let tree = git_index(&["write-tree"]);
    let before = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let forged = repo.git(&[
        "commit-tree",
        &tree,
        "-p",
        &before,
        "-m",
        "synthetic corrupt state",
    ]);
    repo.git(&["update-ref", "refs/stw/v2/state", &forged, &before]);
    forged
}

#[test]
fn save_refuses_a_finished_record_list_with_wrong_git_parents() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "invalid sequence"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "one"]);
    repo.git(&["commit", "--allow-empty", "-m", "two"]);
    repo.run(&["task", "finish"]);
    repo.0 = main;
    let forged = forge_finished(&repo, &task, |stored, event| {
        stored.records.as_mut().unwrap().reverse();
        let records = event["records"].as_array_mut().unwrap();
        records.reverse();
        let head = records.last().unwrap().clone();
        event["head"] = head;
    });
    let out = repo.cmd(&["task", "save", &task]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), forged);
}

#[test]
fn save_refuses_a_no_change_finish_that_contains_records() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "inconsistent no-change"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    repo.run(&["task", "finish"]);
    repo.0 = main;
    let forged = forge_finished(&repo, &task, |_, event| event["no_change"] = true.into());
    let out = repo.cmd(&["task", "save", &task]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), forged);
}

#[test]
fn a_killed_finish_before_publication_can_be_retried() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "interrupted before finish"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let killed = repo
        .cmd(&["task", "finish"])
        .env("STW_UNDO_KILL_AT", "before-task-finish")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    assert_eq!(head, repo.git(&["rev-parse", "HEAD"]));
    assert_eq!(repo.run(&["task", "finish", "--save"]), format!("{task}/1"));
    let admin = std::path::PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
    assert!(!admin.join("HEAD.lock").exists());
    assert!(!admin.join("index.lock").exists());
}

#[test]
fn finish_never_removes_someone_elses_git_locks() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "foreign lock"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let admin = std::path::PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
    let lock = admin.join("HEAD.lock");
    std::fs::write(&lock, "other owner").unwrap();
    assert!(!repo
        .cmd(&["task", "finish"])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(std::fs::read_to_string(lock).unwrap(), "other owner");
}

#[test]
fn a_killed_combined_finish_can_be_retried_in_its_worktree() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "retry combined"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let killed = repo
        .cmd(&["task", "finish", "--save"])
        .env("STW_UNDO_KILL_AT", "after-task-finish")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    assert_eq!(repo.run(&["task", "finish", "--save"]), format!("{task}/1"));
    assert_eq!(repo.run(&["save", &task]), format!("{task}/1"));
}

#[test]
fn recovery_never_removes_an_unrelated_lock_beside_its_marker() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "interrupted with foreign lock"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let killed = repo
        .cmd(&["task", "finish"])
        .env("STW_UNDO_KILL_AT", "before-task-finish")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    let admin = std::path::PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
    let lock = admin.join("HEAD.lock");
    std::fs::remove_file(&lock).unwrap();
    std::fs::write(&lock, "other owner").unwrap();
    assert!(!repo
        .cmd(&["task", "finish"])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(std::fs::read_to_string(lock).unwrap(), "other owner");
}

#[test]
fn saved_actor_and_time_are_in_the_evidence_not_the_manifest() {
    use stw::task_storage::{Actor, Document, Entry};
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "provenance"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    repo.run(&["task", "finish", "--save"]);
    let files = repo.git(&["ls-tree", "-r", "--name-only", "refs/stw/v2/state"]);
    let get = |kind: &str| {
        let prefix = format!("revisions/{task}/{kind}/");
        let path = files
            .lines()
            .find(|line| line.starts_with(&prefix))
            .unwrap();
        let out = Command::new("git")
            .current_dir(&repo.0)
            .args(["show", &format!("refs/stw/v2/state:{path}")])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    };
    let manifest_raw = get("manifests");
    let occurrence_raw = get("occurrences");
    let Entry::Manifest(manifest) = Document::read(&manifest_raw)
        .unwrap()
        .entry()
        .unwrap()
        .clone()
    else {
        panic!("expected manifest")
    };
    let Entry::Occurrence(occurrence) = Document::read(&occurrence_raw)
        .unwrap()
        .entry()
        .unwrap()
        .clone()
    else {
        panic!("expected occurrence")
    };
    assert!(manifest.authorship.is_empty());
    assert_eq!(occurrence.saved_by, Some(Actor::Declared("starter".into())));
    assert!(occurrence.saved_at.is_some());
    assert_eq!(manifest.revision().unwrap(), occurrence.revision);
}

#[test]
fn retry_with_different_finish_options_suggests_safe_save() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "empty interrupted"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    let killed = repo
        .cmd(&["task", "finish", "--no-change"])
        .env("STW_UNDO_KILL_AT", "after-task-finish")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    let retry = repo.cmd(&["task", "finish"]).output().unwrap();
    assert!(!retry.status.success(), "{retry:?}");
    assert!(
        String::from_utf8_lossy(&retry.stderr).contains(&format!("stw task save {task}")),
        "{retry:?}"
    );
    assert!(repo.run(&["task", "save", &task]).contains("no change"));
}

#[test]
fn a_different_actor_cannot_recover_the_authors_interrupted_finish() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "owned interruption"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let killed = repo
        .cmd(&["task", "finish"])
        .env("STW_UNDO_KILL_AT", "before-task-finish")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    let admin = std::path::PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
    let retry = repo
        .cmd(&["task", "finish"])
        .env("STW_ACTOR", "other")
        .output()
        .unwrap();
    assert!(!retry.status.success(), "{retry:?}");
    assert!(admin.join("HEAD.lock").exists());
    assert!(admin.join("index.lock").exists());
    assert_eq!(repo.run(&["task", "finish", "--save"]), format!("{task}/1"));
}

#[test]
fn finished_records_are_reachable_in_an_independent_clone() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "reachable"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.run(&["task", "finish"]);
    let mirror = repo.1.path().join("mirror.git");
    let init = Command::new("git")
        .args(["init", "--bare", "-b", "main"])
        .arg(&mirror)
        .output()
        .unwrap();
    assert!(init.status.success(), "{init:?}");
    let fetch = Command::new("git")
        .current_dir(&mirror)
        .args(["fetch", "-q"])
        .arg(&main)
        .arg("refs/stw/v2/state:refs/stw/v2/state")
        .output()
        .unwrap();
    assert!(fetch.status.success(), "{fetch:?}");
    let found = Command::new("git")
        .current_dir(&mirror)
        .args(["cat-file", "-e", &head])
        .output()
        .unwrap();
    assert!(found.status.success(), "{found:?}");
}

#[test]
fn a_kill_during_lock_setup_can_be_retried_without_stale_locks() {
    for point in ["after-finish-marker", "after-finish-head-lock"] {
        let mut repo = Repo::new();
        let task = repo.run(&["task", "create", "interrupted lock setup"]);
        let started: serde_json::Value =
            serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
        repo.0 = started["worktree"].as_str().unwrap().into();
        repo.git(&["commit", "--allow-empty", "-m", "work"]);
        let head = repo.git(&["rev-parse", "HEAD"]);
        let killed = repo
            .cmd(&["task", "finish"])
            .env("STW_UNDO_KILL_AT", point)
            .output()
            .unwrap();
        assert_eq!(killed.status.code(), None, "{point}: {killed:?}");
        assert_eq!(head, repo.git(&["rev-parse", "HEAD"]));
        assert_eq!(repo.run(&["task", "finish", "--save"]), format!("{task}/1"));
        let admin = std::path::PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
        assert!(!admin.join("HEAD.lock").exists(), "{point}");
        assert!(!admin.join("index.lock").exists(), "{point}");
    }
}

#[test]
fn a_killed_save_after_publication_returns_the_same_revision_on_retry() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "interrupted save"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    repo.run(&["task", "finish"]);
    repo.0 = main;
    let killed = repo
        .cmd(&["task", "save", &task])
        .env("STW_UNDO_KILL_AT", "after-task-save")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    assert_eq!(repo.run(&["task", "save", &task]), format!("{task}/1"));
    let files = repo.git(&["ls-tree", "-r", "--name-only", "refs/stw/v2/state"]);
    assert_eq!(
        files
            .lines()
            .filter(|line| line.starts_with(&format!("revisions/{task}/numbers/")))
            .count(),
        1
    );
}
