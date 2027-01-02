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

fn replay_then_stream_catches_up(r: &mut Repo) -> (String, Vec<String>) {
    let main = r.0.clone();
    let id = r.run(&["task", "create", "replayed work"]);
    let start: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    let worktree: std::path::PathBuf = start["worktree"].as_str().unwrap().into();
    r.0 = worktree.clone();
    for n in 0..3 {
        let name = format!("own-{n}");
        std::fs::write(r.0.join(&name), &name).unwrap();
        r.git(&["add", &name]);
        r.run(&["commit", "-m", &name]);
    }
    r.0 = main.clone();
    for n in 0..5 {
        let name = format!("other-{n}");
        std::fs::write(r.0.join(&name), &name).unwrap();
        r.git(&["add", &name]);
        r.git(&["commit", "-m", &name]);
    }
    let stream = r.git(&["rev-parse", "HEAD"]);
    r.0 = worktree;
    r.git(&["rebase", "main"]);
    std::fs::write(r.0.join("own-3"), "own-3").unwrap();
    r.git(&["add", "own-3"]);
    r.git(&["commit", "-m", "own-3"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let own = r.git(&["rev-list", "--reverse", &format!("{stream}..{head}")]);
    let own = own.lines().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(own.len(), 4);
    r.0 = main;
    r.git(&["merge", "--ff-only", &head]);
    r.0 = start["worktree"].as_str().unwrap().into();
    (id, own)
}

fn stored_records(r: &Repo, id: &str) -> Vec<String> {
    let path = format!("refs/stw/v2/state:tasks/{}/{id}.cbor", &id[..2]);
    let output = Command::new("git")
        .current_dir(&r.0)
        .args(["show", &path])
        .output()
        .unwrap();
    assert!(output.status.success());
    let document = stw::task_storage::Document::read(&output.stdout).unwrap();
    let stw::task_storage::Entry::Task(task) = document.entry().unwrap() else {
        panic!("expected a Task");
    };
    task.records
        .as_ref()
        .unwrap()
        .iter()
        .map(|oid| oid.hex())
        .collect()
}

#[test]
fn finish_keeps_replayed_records_after_the_stream_catches_up() {
    let mut r = Repo::new();
    let (id, own) = replay_then_stream_catches_up(&mut r);
    let overview = stw::overview::tasks(&r.0).unwrap().unwrap();
    let task = overview.tasks.iter().find(|task| task.id == id).unwrap();
    let work = stw::overview::work(
        &r.0,
        true,
        task,
        &std::collections::HashSet::new(),
        std::time::Instant::now() + std::time::Duration::from_secs(30),
    );
    assert_eq!(work.files, Some(4));
    assert_eq!(work.unassigned, Some(4));
    assert!(work.on_stream);
    r.run(&["task", "finish"]);
    assert_eq!(stored_records(&r, &id), own);
}

#[test]
fn commit_keeps_replayed_records_after_the_stream_catches_up() {
    let mut r = Repo::new();
    let (id, mut own) = replay_then_stream_catches_up(&mut r);
    std::fs::write(r.0.join("own-4"), "own-4").unwrap();
    r.git(&["add", "own-4"]);
    r.run(&["commit", "-m", "own-4"]);
    own.push(r.git(&["rev-parse", "HEAD"]));
    assert_eq!(stored_records(&r, &id), own);
}

#[test]
fn finish_refuses_replayed_records_without_the_worktree_reflog() {
    let mut r = Repo::new();
    let (id, _) = replay_then_stream_catches_up(&mut r);
    r.git(&["reflog", "expire", "--expire=now", "HEAD"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let before = stored_records(&r, &id);
    let output = r.cmd(&["task", "finish"]).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(stored_records(&r, &id), before);
}

#[test]
fn commit_refuses_replayed_records_without_the_worktree_reflog() {
    let mut r = Repo::new();
    let (id, _) = replay_then_stream_catches_up(&mut r);
    r.git(&["reflog", "expire", "--expire=now", "HEAD"]);
    std::fs::write(r.0.join("own-4"), "own-4").unwrap();
    r.git(&["add", "own-4"]);
    let head = r.git(&["rev-parse", "HEAD"]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let status = r.git(&["status", "--porcelain"]);
    let before = stored_records(&r, &id);
    let output = r.cmd(&["commit", "-m", "own-4"]).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(r.git(&["status", "--porcelain"]), status);
    assert_eq!(stored_records(&r, &id), before);
}

fn alter_task(r: &Repo, id: &str, update: impl FnOnce(&mut stw::task_storage::Task)) -> String {
    use stw::task_storage::{Document, Entry};
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let output = Command::new("git")
        .current_dir(&r.0)
        .args(["show", &format!("refs/stw/v2/state:{path}")])
        .output()
        .unwrap();
    assert!(output.status.success());
    let Entry::Task(mut task) = Document::read(&output.stdout)
        .unwrap()
        .entry()
        .unwrap()
        .clone()
    else {
        panic!("expected a Task");
    };
    update(&mut task);
    let file = r.1.path().join("altered-task");
    std::fs::write(&file, Entry::Task(task).bytes().unwrap()).unwrap();
    let oid = r.git(&["hash-object", "-w", file.to_str().unwrap()]);
    let index = r.1.path().join("altered-index");
    let git_index = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&r.0)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", "refs/stw/v2/state"]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{oid},{path}"),
    ]);
    let tree = git_index(&["write-tree"]);
    let original = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let altered = r.git(&["commit-tree", &tree, "-p", &original, "-m", "test state"]);
    r.git(&["update-ref", "refs/stw/v2/state", &altered, &original]);
    altered
}

#[test]
fn finish_refuses_replay_when_saved_patches_do_not_match() {
    let mut r = Repo::new();
    let (id, _) = replay_then_stream_catches_up(&mut r);
    let altered = alter_task(&r, &id, |task| task.records.as_mut().unwrap().swap(0, 1));
    let head = r.git(&["rev-parse", "HEAD"]);
    let output = r.cmd(&["task", "finish"]).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), altered);
}

#[test]
fn finish_refuses_replay_onto_an_unrelated_stream_history() {
    let mut r = Repo::new();
    let main = r.0.clone();
    let base = r.git(&["rev-parse", "HEAD"]);
    let id = r.run(&["task", "create", "replayed work"]);
    let start: serde_json::Value =
        serde_json::from_str(&r.run(&["task", "start", &id, "--json"])).unwrap();
    r.0 = start["worktree"].as_str().unwrap().into();
    for n in 0..3 {
        let name = format!("own-{n}");
        std::fs::write(r.0.join(&name), &name).unwrap();
        r.git(&["add", &name]);
        r.run(&["commit", "-m", &name]);
    }
    let worktree = r.0.clone();
    r.0 = main;
    r.git(&["checkout", "--orphan", "unrelated"]);
    r.git(&["commit", "--allow-empty", "-m", "unrelated"]);
    r.git(&["branch", "-f", "main", "HEAD"]);
    r.0 = worktree;
    r.git(&["rebase", "--onto", "main", &base]);
    let head = r.git(&["rev-parse", "HEAD"]);
    r.git(&["branch", "-f", "main", &head]);
    let state = r.git(&["rev-parse", "refs/stw/v2/state"]);
    let before = stored_records(&r, &id);
    let output = r.cmd(&["task", "finish"]).output().unwrap();
    assert!(!output.status.success());
    assert_eq!(r.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(r.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(stored_records(&r, &id), before);
}

#[test]
fn overview_recognizes_only_a_verified_finished_task() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let id = repo.run(&["task", "create", "finish"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &id, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    repo.run(&["task", "finish", "--save"]);
    repo.0 = main;
    let state = |repo: &Repo| {
        stw::overview::tasks(&repo.0)
            .unwrap()
            .unwrap()
            .tasks
            .into_iter()
            .find(|row| row.id == id)
            .unwrap()
            .state
    };
    assert_eq!(state(&repo), stw::overview::State::Finished);
    forge_finished(&repo, &id, |_, event| event["version"] = 0.into());
    assert_eq!(state(&repo), stw::overview::State::Unknown);
}

#[test]
fn replayed_work_amended_and_landed_is_still_own() {
    let mut repo = Repo::new();
    let (id, mut own) = replay_then_stream_catches_up(&mut repo);
    let old = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["commit", "--amend", "-m", "amended"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["update-ref", "refs/heads/main", &head, &old]);
    repo.run(&["task", "finish"]);
    *own.last_mut().unwrap() = head;
    assert_eq!(stored_records(&repo, &id), own);
}

#[test]
fn partially_integrated_records_are_preserved_when_the_stream_has_a_gap() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "partial"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    for name in ["own-a", "own-b", "own-c"] {
        std::fs::write(repo.0.join(name), name).unwrap();
        repo.git(&["add", name]);
        repo.run(&["commit", "-m", name]);
    }
    let first = repo.git(&["rev-parse", "HEAD~2"]);
    let worktree = repo.0.clone();
    repo.0 = main;
    repo.git(&["merge", "--ff-only", &first]);
    std::fs::write(repo.0.join("foreign"), "foreign").unwrap();
    repo.git(&["add", "foreign"]);
    repo.git(&["commit", "-m", "foreign"]);
    repo.0 = worktree;
    repo.git(&["rebase", "main"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let before = stored_records(&repo, &task);
    for args in [vec!["task", "finish"], vec!["commit", "-m", "next"]] {
        let out = repo.cmd(&args).output().unwrap();
        assert!(!out.status.success());
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(
            text.contains(&first) && text.contains("partially integrated"),
            "{text}"
        );
        assert!(text.contains(before.last().unwrap()), "{text}");
        assert!(
            text.contains("git branch backup-task HEAD")
                && text.contains("from a clean checkout")
                && text.contains("stw task finish"),
            "{text}"
        );
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
        assert_eq!(stored_records(&repo, &task), before);
    }
    repo.git(&["branch", "backup-task", "HEAD"]);
    repo.git(&["checkout", "--detach", before.last().unwrap()]);
    repo.run(&["task", "finish"]);
    assert_eq!(stored_records(&repo, &task), before);
    assert_eq!(repo.git(&["rev-parse", "backup-task"]), head);
}

#[test]
fn a_rebase_that_drops_a_saved_record_stays_refused_after_stream_catches_up() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "drop"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    for name in ["own-a", "own-b", "own-c"] {
        std::fs::write(repo.0.join(name), name).unwrap();
        repo.git(&["add", name]);
        repo.run(&["commit", "-m", name]);
    }
    let first = repo.git(&["rev-parse", "HEAD~2"]);
    let worktree = repo.0.clone();
    repo.0 = main;
    std::fs::write(repo.0.join("foreign"), "foreign").unwrap();
    repo.git(&["add", "foreign"]);
    repo.git(&["commit", "-m", "foreign"]);
    repo.0 = worktree;
    repo.git(&["rebase", "--onto", "main", &first]);
    std::fs::write(repo.0.join("own-d"), "own-d").unwrap();
    repo.git(&["add", "own-d"]);
    repo.git(&["commit", "-m", "own-d"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["update-ref", "refs/heads/main", &head]);
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let before = stored_records(&repo, &task);
    let out = repo.cmd(&["task", "finish"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(stored_records(&repo, &task), before);
}

#[test]
fn an_unassigned_record_on_the_stream_is_not_a_no_change_finish() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "unassigned"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let worktree = repo.0.clone();
    repo.0 = main;
    repo.git(&["merge", "--ff-only", &head]);
    repo.0 = worktree;
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = repo
        .cmd(&["task", "finish", "--no-change"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Task has new Records"));
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    repo.run(&["task", "finish"]);
    assert_eq!(stored_records(&repo, &task), [head]);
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
    let refused = repo.cmd(&["task", "finish"]).output().unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("no Records to finish"));
    repo.run(&["task", "finish", "--no-change"]);
    assert_eq!(before, repo.git(&["rev-parse", "HEAD"]));
}

#[test]
fn finish_and_save_help_and_wrong_checkout_are_actionable() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "finish"]);
    let main = repo.0.clone();
    let outside = repo.cmd(&["task", "finish"]).output().unwrap();
    let text = String::from_utf8_lossy(&outside.stderr);
    assert!(!outside.status.success());
    assert!(text.contains("Task worktree"), "{text}");
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["switch", "-c", "local-branch"]);
    let branch = repo.cmd(&["task", "finish"]).output().unwrap();
    let text = String::from_utf8_lossy(&branch.stderr);
    assert!(!branch.status.success());
    assert!(text.contains("detached Task worktree"), "{text}");
    repo.git(&["checkout", "--detach"]);
    repo.run(&["task", "finish", "--no-change"]);
    let again = repo.cmd(&["task", "finish"]).output().unwrap();
    let text = String::from_utf8_lossy(&again.stderr);
    assert!(!again.status.success());
    assert!(
        text.contains("Task worktree") && text.contains("stw task save"),
        "{text}"
    );
    repo.0 = main;
    for action in ["finish", "save"] {
        let help = repo.cmd(&["task", action, "--help"]).output().unwrap();
        let text = String::from_utf8_lossy(&help.stdout);
        assert!(text.contains("Print a machine-readable result"), "{text}");
        if action == "save" {
            assert!(text.contains("Revision"), "{text}");
        }
    }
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
fn a_declared_coordinator_can_save_a_finished_task() {
    use stw::task_storage::{Actor, Document, Entry};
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
        .env_remove("STW_ACTOR")
        .env_remove("STW_AGENT")
        .output()
        .unwrap()
        .status
        .success());
    let saved = repo
        .cmd(&["task", "save", &task])
        .env("STW_ACTOR", "coordinator")
        .output()
        .unwrap();
    assert!(saved.status.success(), "{saved:?}");
    let paths = repo.git(&["ls-tree", "-r", "--name-only", "refs/stw/v2/state"]);
    let event = paths
        .lines()
        .find(|p| p.starts_with(&format!("finished/{task}/events/")))
        .unwrap();
    let event: serde_json::Value = serde_json::from_slice(
        &Command::new("git")
            .current_dir(&repo.0)
            .args(["show", &format!("refs/stw/v2/state:{event}")])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(event["actor"], "starter");
    let occurrence = paths
        .lines()
        .find(|p| p.starts_with(&format!("revisions/{task}/occurrences/")))
        .unwrap();
    let bytes = Command::new("git")
        .current_dir(&repo.0)
        .args(["show", &format!("refs/stw/v2/state:{occurrence}")])
        .output()
        .unwrap()
        .stdout;
    let doc = Document::read(&bytes).unwrap();
    let Entry::Occurrence(occurrence) = doc.entry().unwrap() else {
        panic!("expected occurrence")
    };
    assert_eq!(
        occurrence.saved_by,
        Some(Actor::Declared("coordinator".into()))
    );
    assert!(repo.run(&["task", "save", &task]).ends_with("/1"));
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
    let refused = repo.cmd(&["task", "finish"]).output().unwrap();
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("stw commit"));
    let help = repo.cmd(&["task", "finish", "--help"]).output().unwrap();
    assert!(
        String::from_utf8_lossy(&help.stdout).contains("Finish intentionally without new Records")
    );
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

fn put_state_file(repo: &Repo, path: &str, data: &[u8]) -> String {
    let file = repo.1.path().join("injected-state-object");
    let index = repo.1.path().join("injected-state-index");
    std::fs::write(&file, data).unwrap();
    let oid = repo.git(&["hash-object", "-w", file.to_str().unwrap()]);
    let git_index = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo.0)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", "refs/stw/v2/state"]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{oid},{path}"),
    ]);
    let tree = git_index(&["write-tree"]);
    let old = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let new = repo.git(&["commit-tree", &tree, "-p", &old, "-m", "test state"]);
    repo.git(&["update-ref", "refs/stw/v2/state", &new, &old]);
    new
}

#[cfg(debug_assertions)]
fn wait_for_gate(path: &std::path::Path, task: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !path.join(format!("{task}.ready")).exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "operation did not reach test gate"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
#[cfg(debug_assertions)]
fn finish_refuses_changed_finish_pointer_before_publication() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "changing finish"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let gate = repo.1.path().join("finish-pointer-gate");
    std::fs::create_dir(&gate).unwrap();
    let child = repo
        .cmd(&["task", "finish"])
        .env("STW_TEST_FINISH_GATE", &gate)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_gate(&gate, &task);
    let changed = put_state_file(
        &repo,
        &format!("finished/{task}/current.json"),
        br#"{"version":1,"evidence":[0,0,0,0,0,0,0,0,0,0,0,0,0]}"#,
    );
    std::fs::write(gate.join("release"), "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("finish evidence changed"),
        "{out:?}"
    );
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), changed);
}

#[test]
#[cfg(debug_assertions)]
fn save_refuses_changed_finish_evidence_after_a_retry() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "changing save"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    repo.run(&["task", "finish"]);
    repo.0 = main;
    let gate = repo.1.path().join("save-gate");
    std::fs::create_dir(&gate).unwrap();
    let child = repo
        .cmd(&["task", "save", &task])
        .env("STW_TEST_SAVE_GATE", &gate)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_gate(&gate, &task);
    let changed = forge_finished(&repo, &task, |_, event| {
        event["at"] = (event["at"].as_i64().unwrap() + 1).into()
    });
    std::fs::write(gate.join("release"), "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("Task or finish changed while saving"),
        "{out:?}"
    );
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), changed);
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
    let rows = stw::overview::tasks(&repo.0).unwrap().unwrap().tasks;
    assert_eq!(
        rows.iter().find(|row| row.id == task).unwrap().state,
        stw::overview::State::Unknown
    );
    let out = repo.cmd(&["task", "save", &task]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), forged);
}

#[test]
fn save_names_a_missing_record_object() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "missing Record"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "one"]);
    let missing = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["commit", "--allow-empty", "-m", "two"]);
    repo.run(&["task", "finish"]);
    repo.0 = main;
    let path = repo
        .0
        .join(".git/objects")
        .join(&missing[..2])
        .join(&missing[2..]);
    std::fs::remove_file(path).unwrap();
    let out = repo.cmd(&["task", "save", &task]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(text.contains(&missing) && text.contains("Record"), "{text}");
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
    let rows = stw::overview::tasks(&repo.0).unwrap().unwrap().tasks;
    assert_eq!(
        rows.iter().find(|row| row.id == task).unwrap().state,
        stw::overview::State::Unknown
    );
    let out = repo.cmd(&["task", "save", &task]).output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), forged);
}

#[test]
fn no_change_with_matching_saved_revision_remains_readable() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "previously saved"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    repo.run(&["task", "finish", "--save"]);
    repo.0 = main;
    forge_finished(&repo, &task, |_, event| event["no_change"] = true.into());
    let rows = stw::overview::tasks(&repo.0).unwrap().unwrap().tasks;
    assert_eq!(
        rows.iter().find(|row| row.id == task).unwrap().state,
        stw::overview::State::Finished
    );
    assert_eq!(repo.run(&["task", "save", &task]), format!("{task}/1"));
}

#[test]
fn recovery_refuses_inconsistent_finish_evidence() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "interrupted invalid finish"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "work"]);
    let killed = repo
        .cmd(&["task", "finish"])
        .env("STW_UNDO_KILL_AT", "after-task-finish")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None);
    let admin = std::path::PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
    let forged = forge_finished(&repo, &task, |_, event| event["no_change"] = true.into());
    let retry = repo
        .cmd(&["task", "finish", "--no-change"])
        .output()
        .unwrap();
    assert!(!retry.status.success());
    assert!(admin.join("HEAD.lock").exists());
    assert!(admin.join("index.lock").exists());
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), forged);
}

#[test]
#[cfg(debug_assertions)]
fn concurrent_finishes_cannot_assign_the_same_record_twice() {
    let (repo, tasks) = (0..5)
        .find_map(|_| {
            let mut repo = Repo::new();
            let main = repo.0.clone();
            let mut tasks = Vec::new();
            for name in ["one", "two"] {
                repo.0 = main.clone();
                let id = repo.run(&["task", "create", name]);
                let start: serde_json::Value =
                    serde_json::from_str(&repo.run(&["task", "start", &id, "--json"])).unwrap();
                repo.0 = start["worktree"].as_str().unwrap().into();
                repo.git(&["commit", "--allow-empty", "-m", "same work"]);
                tasks.push((id, repo.0.clone(), repo.git(&["rev-parse", "HEAD"])));
            }
            repo.0 = main;
            (tasks[0].2 == tasks[1].2).then_some((repo, tasks))
        })
        .expect("could not create identical synthetic Records");
    let gate = repo.1.path().join("finish-gate");
    std::fs::create_dir(&gate).unwrap();
    let mut children: Vec<_> = tasks
        .iter()
        .map(|(_, dir, _)| {
            repo.cmd(&["task", "finish"])
                .current_dir(dir)
                .env("STW_TEST_FINISH_GATE", &gate)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let ready = tasks
            .iter()
            .all(|(id, _, _)| gate.join(format!("{id}.ready")).exists());
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "finish operations did not acquire locks"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::fs::write(gate.join("release"), "").unwrap();
    let results: Vec<_> = children
        .iter_mut()
        .map(|child| child.wait().unwrap().success())
        .collect();
    assert_eq!(
        results.iter().filter(|success| **success).count(),
        1,
        "{results:?}"
    );
    for (index, (id, _, _)) in tasks.iter().enumerate() {
        let claim = format!("refs/stw/v2/state:claims/{id}.json");
        let exists = Command::new("git")
            .current_dir(&repo.0)
            .args(["cat-file", "-e", &claim])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        assert_eq!(exists, !results[index]);
    }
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
fn commit_after_an_interrupted_finish_names_the_retry() {
    for point in ["before-task-finish", "after-task-finish"] {
        let mut repo = Repo::new();
        let task = repo.run(&["task", "create", "interrupted"]);
        let started: serde_json::Value =
            serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
        repo.0 = started["worktree"].as_str().unwrap().into();
        repo.git(&["commit", "--allow-empty", "-m", "work"]);
        let killed = repo
            .cmd(&["task", "finish"])
            .env("STW_UNDO_KILL_AT", point)
            .output()
            .unwrap();
        assert_eq!(killed.status.code(), None);
        let out = repo.cmd(&["commit", "-m", "next"]).output().unwrap();
        assert!(!out.status.success());
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            text.contains("stw task finish") && text.contains(&format!("stw task save {task}")),
            "{point}: {text}"
        );
    }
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

#[test]
fn partial_followed_by_unassigned_record_stays_refused() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "partial"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    for name in ["own-a", "own-b", "own-c"] {
        std::fs::write(repo.0.join(name), name).unwrap();
        repo.git(&["add", name]);
        repo.run(&["commit", "-m", name]);
    }
    let first = repo.git(&["rev-parse", "HEAD~2"]);
    let worktree = repo.0.clone();
    repo.0 = main;
    repo.git(&["merge", "--ff-only", &first]);
    std::fs::write(repo.0.join("foreign"), "foreign").unwrap();
    repo.git(&["add", "foreign"]);
    repo.git(&["commit", "-m", "foreign"]);
    repo.0 = worktree;
    repo.git(&["rebase", "main"]);
    repo.git(&["commit", "--allow-empty", "-m", "next"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let before = stored_records(&repo, &task);
    for args in [vec!["task", "finish"], vec!["commit", "-m", "next"]] {
        let out = repo.cmd(&args).output().unwrap();
        assert!(!out.status.success());
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(
            text.contains(&first) && text.contains("partially integrated"),
            "{text}"
        );
        assert!(text.contains(before.last().unwrap()), "{text}");
        assert!(
            text.contains("git branch backup-task HEAD")
                && text.contains("from a clean checkout")
                && text.contains("stw task finish"),
            "{text}"
        );
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
        assert_eq!(stored_records(&repo, &task), before);
    }
    repo.git(&["branch", "backup-task", "HEAD"]);
    repo.git(&["checkout", "--detach", before.last().unwrap()]);
    repo.run(&["task", "finish"]);
    assert_eq!(stored_records(&repo, &task), before);
    assert_eq!(repo.git(&["rev-parse", "backup-task"]), head);
}

#[test]
fn amended_unassigned_record_is_new_work() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "unassigned"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    std::fs::write(repo.0.join("file"), "work").unwrap();
    repo.git(&["add", "file"]);
    repo.git(&["commit", "-m", "work"]);
    repo.git(&["commit", "--amend", "--allow-empty", "-m", "amend"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let worktree = repo.0.clone();
    repo.0 = main;
    repo.git(&["merge", "--ff-only", &head]);
    repo.0 = worktree;
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = repo
        .cmd(&["task", "finish", "--no-change"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("new Records"));
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    repo.run(&["task", "finish"]);
    assert_eq!(stored_records(&repo, &task).last(), Some(&head));
}

#[test]
fn reverted_unassigned_record_is_new_work() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "unassigned"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    std::fs::write(repo.0.join("file"), "work").unwrap();
    repo.git(&["add", "file"]);
    repo.git(&["commit", "-m", "work"]);
    repo.git(&["revert", "--no-edit", "HEAD"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let worktree = repo.0.clone();
    repo.0 = main;
    repo.git(&["merge", "--ff-only", &head]);
    repo.0 = worktree;
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = repo
        .cmd(&["task", "finish", "--no-change"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("new Records"));
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    repo.run(&["task", "finish"]);
    assert_eq!(stored_records(&repo, &task).last(), Some(&head));
}

#[test]
fn replayed_unassigned_work_cannot_finish_without_change() {
    for replay in ["cherry-pick", "rebase"] {
        let mut repo = Repo::new();
        let main = repo.0.clone();
        let task = repo.run(&["task", "create", "unassigned replay"]);
        let started: serde_json::Value =
            serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
        repo.0 = started["worktree"].as_str().unwrap().into();
        let base = repo.git(&["rev-parse", "HEAD"]);
        std::fs::write(repo.0.join("work"), "own work").unwrap();
        repo.git(&["add", "work"]);
        repo.git(&["commit", "-m", "work"]);
        let own = repo.git(&["rev-parse", "HEAD"]);
        let worktree = repo.0.clone();
        repo.0 = main.clone();
        std::fs::write(repo.0.join("upstream"), "upstream work").unwrap();
        repo.git(&["add", "upstream"]);
        repo.git(&["commit", "-m", "upstream"]);
        repo.0 = worktree.clone();
        if replay == "cherry-pick" {
            repo.git(&["reset", "--hard", "main"]);
            repo.git(&["cherry-pick", &own]);
        } else {
            repo.git(&["rebase", "main"]);
        }
        let head = repo.git(&["rev-parse", "HEAD"]);
        assert_ne!(head, base);
        repo.0 = main;
        repo.git(&["merge", "--ff-only", &head]);
        repo.0 = worktree;
        let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
        let out = repo
            .cmd(&["task", "finish", "--no-change"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{replay}: {out:?}");
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(text.contains("new Records"), "{replay}: {text}");
        assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    }
}

#[test]
fn missing_saved_record_is_rejected_even_when_new_count_matches() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "drop"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    for name in ["own-a", "own-b", "own-c"] {
        std::fs::write(repo.0.join(name), name).unwrap();
        repo.git(&["add", name]);
        repo.run(&["commit", "-m", name]);
    }
    let first = repo.git(&["rev-parse", "HEAD~2"]);
    let worktree = repo.0.clone();
    repo.0 = main;
    std::fs::write(repo.0.join("foreign"), "foreign").unwrap();
    repo.git(&["add", "foreign"]);
    repo.git(&["commit", "-m", "foreign"]);
    repo.0 = worktree;
    repo.git(&["rebase", "--onto", "main", &first]);
    std::fs::write(repo.0.join("own-d"), "own-d").unwrap();
    repo.git(&["add", "own-d"]);
    repo.git(&["commit", "-m", "own-d"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let before = stored_records(&repo, &task);
    let out = repo.cmd(&["task", "finish"]).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains(&first));
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(stored_records(&repo, &task), before);
}

#[test]
fn no_change_accepts_only_a_pure_stream_advance() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "stream advance"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    std::fs::write(main.join("stream"), "stream").unwrap();
    repo.git(&["add", "stream"]);
    repo.git(&["commit", "-m", "stream"]);
    repo.0 = worktree;
    repo.git(&["merge", "--ff-only", "main"]);
    repo.run(&["task", "finish", "--no-change"]);
}

#[test]
fn no_change_accepts_return_to_the_saved_base_after_local_work() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "reset local work"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    let base = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["commit", "--allow-empty", "-m", "local"]);
    repo.git(&["reset", "--hard", &base]);
    repo.run(&["task", "finish", "--no-change"]);
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), base);
}

#[test]
fn unassigned_local_record_on_stream_is_not_lost_before_next_commit() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "local then stream"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    repo.0 = worktree.clone();
    std::fs::write(repo.0.join("first"), "first").unwrap();
    repo.git(&["add", "first"]);
    repo.git(&["commit", "-m", "first"]);
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.0 = main;
    repo.git(&["merge", "--ff-only", &first]);
    repo.0 = worktree;
    std::fs::write(repo.0.join("second"), "second").unwrap();
    repo.git(&["add", "second"]);
    repo.run(&["commit", "-m", "second"]);
    let second = repo.git(&["rev-parse", "HEAD"]);
    repo.run(&["task", "finish"]);
    assert_eq!(stored_records(&repo, &task), [first, second]);
}

#[test]
fn unassigned_local_record_before_a_foreign_stream_gap_is_not_lost() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "local before stream gap"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    repo.0 = worktree.clone();
    std::fs::write(repo.0.join("first"), "first").unwrap();
    repo.git(&["add", "first"]);
    repo.git(&["commit", "-m", "first"]);
    let first = repo.git(&["rev-parse", "HEAD"]);
    repo.0 = main;
    repo.git(&["merge", "--ff-only", &first]);
    std::fs::write(repo.0.join("foreign"), "foreign").unwrap();
    repo.git(&["add", "foreign"]);
    repo.git(&["commit", "-m", "foreign"]);
    repo.0 = worktree;
    repo.git(&["rebase", "main"]);
    std::fs::write(repo.0.join("second"), "second").unwrap();
    repo.git(&["add", "second"]);
    repo.git(&["commit", "-m", "second"]);
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = repo.cmd(&["task", "finish"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert!(stored_records(&repo, &task).is_empty());
}

#[test]
fn saved_records_on_stream_are_kept_with_a_direct_local_suffix() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "stream catches saved records"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    repo.0 = worktree.clone();
    for name in ["first", "second"] {
        std::fs::write(repo.0.join(name), name).unwrap();
        repo.git(&["add", name]);
        repo.run(&["commit", "-m", name]);
    }
    let mut expected = stored_records(&repo, &task);
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.0 = main;
    repo.git(&["merge", "--ff-only", &head]);
    repo.0 = worktree;
    std::fs::write(repo.0.join("third"), "third").unwrap();
    repo.git(&["add", "third"]);
    repo.git(&["commit", "-m", "third"]);
    expected.push(repo.git(&["rev-parse", "HEAD"]));
    repo.run(&["task", "finish"]);
    assert_eq!(stored_records(&repo, &task), expected);
}

#[test]
fn no_change_accepts_existing_saved_records_in_a_reopened_fixture() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "reopened fixture"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    std::fs::write(repo.0.join("work"), "work").unwrap();
    repo.git(&["add", "work"]);
    repo.run(&["commit", "-m", "work"]);
    let admin = std::path::PathBuf::from(repo.git(&["rev-parse", "--absolute-git-dir"]));
    let marker = admin.join("stw-task-binding");
    let binding = std::fs::read(&marker).unwrap();
    let old = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let claim_path = format!("claims/{task}.json");
    let claim = repo.git(&["rev-parse", &format!("{old}:{claim_path}")]);
    repo.run(&["task", "finish", "--save"]);
    let current = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let index = repo.1.path().join("reopened-fixture-index");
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
    git_index(&["read-tree", &current]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{claim},{claim_path}"),
    ]);
    let tree = git_index(&["write-tree"]);
    let reopened = repo.git(&[
        "commit-tree",
        &tree,
        "-p",
        &current,
        "-m",
        "synthetic reopened task",
    ]);
    repo.git(&["update-ref", "refs/stw/v2/state", &reopened, &current]);
    std::fs::write(marker, binding).unwrap();
    repo.run(&["task", "finish", "--no-change"]);
    assert_eq!(repo.run(&["task", "save", &task]), format!("{task}/1"));
}

#[test]
fn no_change_accepts_each_pure_stream_update() {
    for mode in ["merge", "rebase", "checkout", "reset", "pull"] {
        let mut repo = Repo::new();
        let main = repo.0.clone();
        let task = repo.run(&["task", "create", "pure stream update"]);
        let started: serde_json::Value =
            serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
        let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
        std::fs::write(main.join("stream"), "stream").unwrap();
        repo.git(&["add", "stream"]);
        repo.git(&["commit", "-m", "stream"]);
        repo.0 = worktree;
        match mode {
            "merge" => {
                repo.git(&["merge", "--ff-only", "main"]);
            }
            "rebase" => {
                repo.git(&["rebase", "main"]);
            }
            "checkout" => {
                repo.git(&["checkout", "--detach", "main"]);
            }
            "reset" => {
                repo.git(&["reset", "--hard", "main"]);
            }
            "pull" => {
                repo.git(&["pull", "--ff-only", main.to_str().unwrap(), "main"]);
            }
            _ => unreachable!(),
        }
        let output = repo
            .cmd(&["task", "finish", "--no-change"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{mode}: {output:?}");
    }
}

#[test]
fn unassigned_local_record_on_stream_is_not_lost_by_finish() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "local then finish"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    repo.0 = worktree.clone();
    std::fs::write(repo.0.join("work"), "work").unwrap();
    repo.git(&["add", "work"]);
    repo.git(&["commit", "-m", "work"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.0 = main;
    repo.git(&["merge", "--ff-only", &head]);
    repo.0 = worktree;
    repo.run(&["task", "finish"]);
    assert_eq!(stored_records(&repo, &task), [head]);
}

#[test]
fn saved_record_matching_one_stream_cherry_pick_is_kept() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "stream cherry pick"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    repo.0 = worktree.clone();
    std::fs::write(repo.0.join("own"), "own").unwrap();
    repo.git(&["add", "own"]);
    repo.run(&["commit", "-m", "own"]);
    let own = repo.git(&["rev-parse", "HEAD"]);
    repo.0 = main;
    std::fs::write(repo.0.join("foreign"), "foreign").unwrap();
    repo.git(&["add", "foreign"]);
    repo.git(&["commit", "-m", "foreign"]);
    let base = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["cherry-pick", &own]);
    let picked = repo.git(&["rev-parse", "HEAD"]);
    assert_ne!(own, picked);
    repo.0 = worktree;
    repo.git(&["checkout", "--detach", &picked]);
    repo.run(&["task", "finish", "--save"]);
    assert_eq!(repo.git(&["rev-parse", &format!("{picked}^")]), base);
    assert_eq!(stored_records(&repo, &task), [picked]);
}

#[test]
fn duplicate_matching_stream_patches_are_not_assigned_ambiguously() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "ambiguous stream picks"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    repo.0 = worktree.clone();
    std::fs::write(repo.0.join("own"), "own").unwrap();
    repo.git(&["add", "own"]);
    repo.run(&["commit", "-m", "own"]);
    let own = repo.git(&["rev-parse", "HEAD"]);
    repo.0 = main;
    std::fs::write(repo.0.join("foreign"), "foreign").unwrap();
    repo.git(&["add", "foreign"]);
    repo.git(&["commit", "-m", "foreign"]);
    repo.git(&["cherry-pick", &own]);
    repo.git(&["revert", "--no-edit", "HEAD"]);
    repo.git(&["cherry-pick", &own]);
    let picked = repo.git(&["rev-parse", "HEAD"]);
    repo.0 = worktree;
    repo.git(&["checkout", "--detach", &picked]);
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = repo.cmd(&["task", "finish"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(stored_records(&repo, &task), [own]);
}

#[test]
fn no_change_refuses_new_records_already_assigned_to_the_task() {
    let mut repo = Repo::new();
    let task = repo.run(&["task", "create", "new assigned record"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    std::fs::write(repo.0.join("work"), "work").unwrap();
    repo.git(&["add", "work"]);
    repo.run(&["commit", "-m", "assigned"]);
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = repo
        .cmd(&["task", "finish", "--no-change"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Task has new Records"));
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
}

#[test]
fn saved_record_rebased_then_amended_remains_assigned() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "rebase then amend"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    repo.0 = worktree.clone();
    std::fs::write(repo.0.join("own"), "first").unwrap();
    repo.git(&["add", "own"]);
    repo.run(&["commit", "-m", "own"]);
    repo.0 = main;
    std::fs::write(repo.0.join("stream"), "stream").unwrap();
    repo.git(&["add", "stream"]);
    repo.git(&["commit", "-m", "stream"]);
    let stream = repo.git(&["rev-parse", "HEAD"]);
    repo.0 = worktree;
    repo.git(&["rebase", "main"]);
    std::fs::write(repo.0.join("own"), "amended").unwrap();
    repo.git(&["add", "own"]);
    repo.git(&["commit", "--amend", "--no-edit"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    repo.run(&["task", "finish", "--save"]);
    assert_eq!(stored_records(&repo, &task), [head.clone()]);
    assert_eq!(repo.git(&["rev-parse", &format!("{head}^")]), stream);
}

#[test]
fn saved_empty_record_survives_rebase_only_with_local_reflog() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "empty record replay"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    repo.0 = worktree.clone();
    repo.git(&["commit", "--allow-empty", "-m", "empty"]);
    std::fs::write(repo.0.join("own"), "own").unwrap();
    repo.git(&["add", "own"]);
    repo.run(&["commit", "-m", "own"]);
    let original = stored_records(&repo, &task);
    assert_eq!(original.len(), 2);
    repo.0 = main;
    std::fs::write(repo.0.join("stream"), "stream").unwrap();
    repo.git(&["add", "stream"]);
    repo.git(&["commit", "-m", "stream"]);
    repo.0 = worktree;
    repo.git(&["rebase", "main"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let first = repo.git(&["rev-parse", "HEAD^"]);
    assert_ne!(first, original[0]);
    repo.run(&["task", "finish"]);
    assert_eq!(stored_records(&repo, &task), [first, head]);
}

#[test]
fn saved_empty_record_replay_without_reflog_is_refused() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let task = repo.run(&["task", "create", "empty record replay"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
    let worktree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
    repo.0 = worktree.clone();
    repo.git(&["commit", "--allow-empty", "-m", "empty"]);
    std::fs::write(repo.0.join("own"), "own").unwrap();
    repo.git(&["add", "own"]);
    repo.run(&["commit", "-m", "own"]);
    let original = stored_records(&repo, &task);
    assert_eq!(original.len(), 2);
    repo.0 = main;
    std::fs::write(repo.0.join("stream"), "stream").unwrap();
    repo.git(&["add", "stream"]);
    repo.git(&["commit", "-m", "stream"]);
    repo.0 = worktree;
    repo.git(&["rebase", "main"]);
    let head = repo.git(&["rev-parse", "HEAD"]);
    let first = repo.git(&["rev-parse", "HEAD^"]);
    assert_ne!(first, original[0]);
    repo.git(&["reflog", "expire", "--expire=now", "HEAD"]);
    let state = repo.git(&["rev-parse", "refs/stw/v2/state"]);
    let out = repo.cmd(&["task", "finish"]).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(repo.git(&["rev-parse", "refs/stw/v2/state"]), state);
    assert_eq!(stored_records(&repo, &task), original);
    assert_eq!(repo.git(&["rev-parse", "HEAD"]), head);
}

/// One Task in a repository: `main` is the Stream's checkout, `tree` the Task's.
struct Scene {
    repo: Repo,
    main: std::path::PathBuf,
    tree: std::path::PathBuf,
    task: String,
    base: String,
}

impl Scene {
    fn new() -> Self {
        let mut repo = Repo::new();
        repo.git(&["config", "core.editor", "true"]);
        let main = repo.0.clone();
        let task = repo.run(&["task", "create", "table"]);
        let started: serde_json::Value =
            serde_json::from_str(&repo.run(&["task", "start", &task, "--json"])).unwrap();
        let tree = std::path::PathBuf::from(started["worktree"].as_str().unwrap());
        repo.0 = tree.clone();
        let base = repo.git(&["rev-parse", "HEAD"]);
        Self {
            repo,
            main,
            tree,
            task,
            base,
        }
    }
    fn git(&self, args: &[&str]) -> String {
        self.repo.git(args)
    }
    fn in_main(&mut self, args: &[&str]) -> String {
        self.repo.0 = self.main.clone();
        let out = self.repo.git(args);
        self.repo.0 = self.tree.clone();
        out
    }
    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.repo.0.join(name), content).unwrap();
        self.git(&["add", name]);
    }
    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }
    /// A Record made by `stw commit`.
    fn record(&self, name: &str) -> String {
        self.write(name, name);
        self.repo.run(&["commit", "-m", name]);
        self.head()
    }
    /// Own work made by plain Git, not assigned yet.
    fn plain(&self, name: &str) -> String {
        self.write(name, name);
        self.git(&["commit", "-m", name]);
        self.head()
    }
    fn stream(&mut self, name: &str) -> String {
        self.repo.0 = self.main.clone();
        let id = self.plain(name);
        self.repo.0 = self.tree.clone();
        id
    }
    /// A rebase that stops at a conflict, resolved and continued.
    fn resolved_rebase(&mut self, name: &str) {
        self.repo.0 = self.main.clone();
        self.plain(name);
        let text = "stream\n";
        self.write(name, text);
        self.git(&["commit", "--amend", "--no-edit"]);
        self.repo.0 = self.tree.clone();
        let out = Command::new("git")
            .current_dir(&self.tree)
            .args(["rebase", "main"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{out:?}");
        self.write(name, "resolved\n");
        self.git(&["rebase", "--continue"]);
    }
    fn rebase_todo(&self, edit: &str, onto: &str) {
        let out = Command::new("git")
            .current_dir(&self.tree)
            .env("GIT_SEQUENCE_EDITOR", format!("sed -i.bak {edit}"))
            .args(["rebase", "-i", onto])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
}

enum Want {
    /// Finish succeeds and stores exactly these Records.
    Stored(Vec<String>),
    /// Refused with all of these words, and nothing changes.
    Refused(Vec<String>),
}

fn check(
    failed: &mut Vec<String>,
    name: &str,
    args: &[&str],
    scene: impl FnOnce(&mut Scene) -> Want,
) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut s = Scene::new();
        let want = scene(&mut s);
        let head = s.head();
        let state = s.git(&["rev-parse", "refs/stw/v2/state"]);
        let out = s.repo.cmd(args).output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert_eq!(s.head(), head);
        match want {
            Want::Stored(records) => {
                assert!(out.status.success(), "{text}");
                assert_eq!(stored_records(&s.repo, &s.task), records);
            }
            Want::Refused(words) => {
                assert!(!out.status.success(), "accepted");
                assert_eq!(s.git(&["rev-parse", "refs/stw/v2/state"]), state);
                for word in words {
                    assert!(text.contains(&word), "no {word:?} in {text}");
                }
            }
        }
    }));
    if let Err(panic) = result {
        let why = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| panic.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_default();
        failed.push(format!("{name}: {why}"));
    }
}

fn words(list: &[&str]) -> Want {
    Want::Refused(list.iter().map(|s| s.to_string()).collect())
}

#[test]
fn every_assigned_record_is_proven_at_finish() {
    let finish: &[&str] = &["task", "finish"];
    let mut failed = Vec::new();
    check(&mut failed, "amend", finish, |s| {
        s.record("a");
        s.write("a", "changed");
        s.git(&["commit", "--amend", "--no-edit"]);
        Want::Stored(vec![s.head()])
    });
    check(&mut failed, "amend with a new message", finish, |s| {
        s.record("a");
        s.git(&["commit", "--amend", "-m", "b"]);
        Want::Stored(vec![s.head()])
    });
    check(&mut failed, "rebase then amend", finish, |s| {
        s.record("a");
        s.stream("s");
        s.git(&["rebase", "main"]);
        s.write("a", "changed");
        s.git(&["commit", "--amend", "--no-edit"]);
        Want::Stored(vec![s.head()])
    });
    check(&mut failed, "amend then rebase", finish, |s| {
        s.record("a");
        s.write("a", "changed");
        s.git(&["commit", "--amend", "--no-edit"]);
        s.stream("s");
        s.git(&["rebase", "main"]);
        Want::Stored(vec![s.head()])
    });
    check(&mut failed, "resolved conflict", finish, |s| {
        s.record("a");
        s.resolved_rebase("a");
        Want::Stored(vec![s.head()])
    });
    check(
        &mut failed,
        "resolved conflict in the first of two",
        finish,
        |s| {
            s.record("a");
            s.record("b");
            s.resolved_rebase("a");
            Want::Stored(vec![s.git(&["rev-parse", "HEAD^"]), s.head()])
        },
    );
    check(&mut failed, "squash by soft reset", finish, |s| {
        s.record("a");
        s.record("b");
        s.git(&["reset", "--soft", &s.base]);
        s.git(&["commit", "-m", "both"]);
        Want::Stored(vec![s.head()])
    });
    check(&mut failed, "revert of an own Record", finish, |s| {
        let a = s.record("a");
        s.git(&["revert", "--no-edit", "HEAD"]);
        Want::Stored(vec![a, s.head()])
    });
    check(&mut failed, "merged into the Stream", finish, |s| {
        let a = s.record("a");
        s.in_main(&["merge", "--ff-only", &a]);
        Want::Stored(vec![a])
    });
    check(&mut failed, "cherry-picked into the Stream", finish, |s| {
        let a = s.record("a");
        s.stream("s");
        s.in_main(&["cherry-pick", &a]);
        s.git(&["checkout", "--detach", "main"]);
        Want::Stored(vec![s.head()])
    });
    check(&mut failed, "empty Record by reflog", finish, |s| {
        s.git(&["commit", "--allow-empty", "-m", "e"]);
        s.record("a");
        s.stream("s");
        s.git(&["rebase", "main"]);
        Want::Stored(vec![s.git(&["rev-parse", "HEAD^"]), s.head()])
    });
    check(&mut failed, "dropped by reset", finish, |s| {
        s.record("a");
        let b = s.record("b");
        s.git(&["reset", "--hard", "HEAD^"]);
        words(&[&b])
    });
    check(&mut failed, "replaced by other work", finish, |s| {
        let a = s.record("a");
        s.git(&["reset", "--hard", &s.base]);
        s.plain("c");
        words(&[&a])
    });
    check(&mut failed, "as many new commits", finish, |s| {
        s.record("a");
        let b = s.record("b");
        s.git(&["reset", "--hard", "HEAD^"]);
        s.plain("c");
        words(&[&b])
    });
    check(&mut failed, "squash that drops content", finish, |s| {
        let a = s.record("a");
        s.record("b");
        s.git(&["reset", "--soft", &s.base]);
        s.git(&["rm", "-q", "--cached", "a"]);
        std::fs::remove_file(s.tree.join("a")).unwrap();
        s.git(&["commit", "-m", "only b"]);
        words(&[&a])
    });
    check(&mut failed, "empty Record dropped", finish, |s| {
        s.git(&["commit", "--allow-empty", "-m", "e"]);
        s.record("a");
        let e = s.git(&["rev-parse", "HEAD^"]);
        s.stream("s");
        s.git(&["rebase", "--onto", "main", "HEAD^"]);
        words(&[&e])
    });
    check(
        &mut failed,
        "partly landed and another commit",
        finish,
        |s| {
            let a = s.record("a");
            s.record("b");
            s.record("c");
            s.in_main(&["merge", "--ff-only", &a]);
            s.stream("s");
            s.git(&["rebase", "main"]);
            s.git(&["commit", "--allow-empty", "-m", "next"]);
            words(&[&a])
        },
    );
    check(&mut failed, "cherry-picked twice", finish, |s| {
        let a = s.record("a");
        s.stream("s");
        s.in_main(&["cherry-pick", &a]);
        s.in_main(&["revert", "--no-edit", "HEAD"]);
        s.in_main(&["cherry-pick", &a]);
        s.git(&["checkout", "--detach", "main"]);
        words(&[&a])
    });
    check(&mut failed, "foreign tip checked out", finish, |s| {
        let a = s.record("a");
        s.in_main(&["switch", "-q", "-c", "other"]);
        let other = s.stream("o");
        s.in_main(&["switch", "-q", "main"]);
        s.git(&["checkout", "--detach", &other]);
        words(&[&a])
    });
    // May be refused: the way back that is named must work.
    for (name, edit) in [("reword", "1s/^pick/reword/"), ("fixup", "2s/^pick/fixup/")] {
        let s = Scene::new();
        s.record("a");
        let b = s.record("b");
        s.rebase_todo(edit, &s.base);
        let out = s.repo.cmd(finish).output().unwrap();
        if !out.status.success() {
            let text = String::from_utf8_lossy(&out.stderr);
            if !text.contains(&format!("git checkout --detach {b}")) {
                failed.push(format!("{name}: no way back in {text}"));
                continue;
            }
            s.git(&["branch", "backup-task", "HEAD"]);
            s.git(&["checkout", "-q", "--detach", &b]);
            if !s.repo.cmd(finish).output().unwrap().status.success() {
                failed.push(format!("{name}: the way back fails"));
            }
        }
    }
    check(&mut failed, "plain commit on merged Records", finish, |s| {
        let a = s.record("a");
        let b = s.record("b");
        let p = s.plain("p");
        s.in_main(&["merge", "--ff-only", &p]);
        Want::Stored(vec![a, b, p])
    });
    check(
        &mut failed,
        "plain commit, two of three landed",
        finish,
        |s| {
            let a = s.record("a");
            let b = s.record("b");
            s.in_main(&["merge", "--ff-only", &b]);
            let c = s.record("c");
            let p = s.plain("p");
            Want::Stored(vec![a, b, c, p])
        },
    );
    check(&mut failed, "plain commit, rebased, landed", finish, |s| {
        s.record("a");
        s.plain("p");
        s.stream("s");
        s.git(&["rebase", "main"]);
        let records = vec![s.git(&["rev-parse", "HEAD^"]), s.head()];
        s.in_main(&["merge", "--ff-only", &records[1]]);
        Want::Stored(records)
    });
    check(
        &mut failed,
        "first cherry-picked, dropped by rebase",
        finish,
        |s| {
            let a = s.record("a");
            s.record("b");
            s.stream("s");
            s.in_main(&["cherry-pick", &a]);
            s.git(&["-c", "advice.skippedCherryPicks=false", "rebase", "main"]);
            Want::Stored(vec![s.git(&["rev-parse", "HEAD^"]), s.head()])
        },
    );
    check(&mut failed, "revert, reapply, rebase", finish, |s| {
        s.record("a");
        s.git(&["revert", "--no-edit", "HEAD"]);
        s.git(&["revert", "--no-edit", "HEAD"]);
        s.stream("s");
        s.git(&["rebase", "main"]);
        let all = s.git(&["rev-list", "--reverse", "main..HEAD"]);
        Want::Stored(all.lines().map(str::to_owned).collect())
    });
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn no_change_means_no_new_record() {
    let none: &[&str] = &["task", "finish", "--no-change"];
    let mut failed = Vec::new();
    check(&mut failed, "nothing", none, |_| Want::Stored(vec![]));
    check(&mut failed, "made and reset away", none, |s| {
        s.plain("a");
        s.git(&["reset", "--hard", &s.base]);
        Want::Stored(vec![])
    });
    for (name, args) in [
        ("merge", vec!["merge", "--ff-only", "main"]),
        ("rebase", vec!["rebase", "main"]),
        ("checkout", vec!["checkout", "--detach", "main"]),
        ("reset", vec!["reset", "--hard", "main"]),
    ] {
        check(&mut failed, name, none, |s| {
            s.stream("s");
            s.git(&args);
            Want::Stored(vec![])
        });
    }
    check(&mut failed, "pull", none, |s| {
        s.stream("s");
        let main = s.main.to_str().unwrap().to_owned();
        s.git(&["pull", "--ff-only", &main, "main"]);
        Want::Stored(vec![])
    });
    check(&mut failed, "another branch and back", none, |s| {
        s.stream("s");
        s.git(&["checkout", "--detach", "main"]);
        s.stream("t");
        s.git(&["merge", "--ff-only", "main"]);
        Want::Stored(vec![])
    });
    check(&mut failed, "unassigned on the Stream", none, |s| {
        let a = s.plain("a");
        s.in_main(&["merge", "--ff-only", &a]);
        words(&["new Records"])
    });
    check(&mut failed, "amended", none, |s| {
        s.plain("a");
        s.git(&["commit", "--amend", "-m", "b"]);
        let a = s.head();
        s.in_main(&["merge", "--ff-only", &a]);
        words(&["new Records"])
    });
    check(&mut failed, "reverted", none, |s| {
        s.plain("a");
        s.git(&["revert", "--no-edit", "HEAD"]);
        let a = s.head();
        s.in_main(&["merge", "--ff-only", &a]);
        words(&["new Records"])
    });
    check(&mut failed, "cherry-picked there, reset here", none, |s| {
        let a = s.plain("a");
        s.stream("s");
        s.in_main(&["cherry-pick", &a]);
        s.git(&["reset", "--hard", "main"]);
        words(&[&a])
    });
    check(&mut failed, "made, reset, Stream advanced", none, |s| {
        let a = s.plain("a");
        s.git(&["reset", "--hard", &s.base]);
        s.stream("s");
        s.git(&["merge", "--ff-only", "main"]);
        words(&[&a, &s.base])
    });
    check(&mut failed, "new Record", none, |s| {
        s.record("a");
        words(&["new Records"])
    });
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn own_work_that_already_lies_on_the_stream_is_taken_over() {
    let finish: &[&str] = &["task", "finish"];
    let mut failed = Vec::new();
    check(&mut failed, "one", finish, |s| {
        let a = s.plain("a");
        s.in_main(&["merge", "--ff-only", &a]);
        Want::Stored(vec![a])
    });
    check(&mut failed, "amended", finish, |s| {
        s.plain("a");
        s.git(&["commit", "--amend", "-m", "b"]);
        let a = s.head();
        s.in_main(&["merge", "--ff-only", &a]);
        Want::Stored(vec![a])
    });
    check(&mut failed, "reverted", finish, |s| {
        let a = s.plain("a");
        s.git(&["revert", "--no-edit", "HEAD"]);
        let r = s.head();
        s.in_main(&["merge", "--ff-only", &r]);
        Want::Stored(vec![a, r])
    });
    check(&mut failed, "one landed, one not", finish, |s| {
        let a = s.plain("a");
        s.in_main(&["merge", "--ff-only", &a]);
        let b = s.plain("b");
        Want::Stored(vec![a, b])
    });
    check(&mut failed, "amended then one more", finish, |s| {
        s.plain("a");
        s.git(&["commit", "--amend", "-m", "a2"]);
        let a = s.head();
        s.in_main(&["merge", "--ff-only", &a]);
        let b = s.plain("b");
        Want::Stored(vec![a, b])
    });
    check(&mut failed, "rebased then landed", finish, |s| {
        s.plain("a");
        s.stream("s");
        s.git(&["rebase", "main"]);
        let a = s.head();
        s.in_main(&["merge", "--ff-only", &a]);
        Want::Stored(vec![a])
    });
    for (name, take) in [
        ("merged main first", ["merge", "--ff-only", "main"]),
        ("checked main out first", ["checkout", "--detach", "main"]),
    ] {
        for amend in [false, true] {
            check(&mut failed, name, finish, |s| {
                s.stream("s");
                s.git(&take);
                let mut p = s.plain("p");
                if amend {
                    s.git(&["commit", "--amend", "-m", "p2"]);
                    p = s.head();
                }
                s.in_main(&["merge", "--ff-only", &p]);
                Want::Stored(vec![p])
            });
        }
    }
    check(&mut failed, "below the Stream", finish, |s| {
        let a = s.plain("a");
        s.in_main(&["merge", "--ff-only", &a]);
        s.stream("s");
        s.git(&["rebase", "main"]);
        words(&[&format!("git checkout --detach {a}")])
    });
    check(
        &mut failed,
        "cherry-picked there, reset here",
        finish,
        |s| {
            let a = s.plain("a");
            s.stream("s");
            s.in_main(&["cherry-pick", &a]);
            s.git(&["reset", "--hard", "main"]);
            words(&[&format!("git checkout --detach {a}")])
        },
    );
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn commit_takes_own_work_over_or_names_a_way_that_works() {
    for amend in [false, true] {
        let mut s = Scene::new();
        let mut a = s.plain("a");
        if amend {
            s.git(&["commit", "--amend", "-m", "a2"]);
            a = s.head();
        }
        s.in_main(&["merge", "--ff-only", &a]);
        let b = s.record("b");
        assert_eq!(stored_records(&s.repo, &s.task), [a, b]);
    }
    let mut s = Scene::new();
    s.stream("s");
    s.git(&["merge", "--ff-only", "main"]);
    let a = s.plain("a");
    s.in_main(&["merge", "--ff-only", &a]);
    let b = s.record("b");
    assert_eq!(stored_records(&s.repo, &s.task), [a, b]);
    let mut s = Scene::new();
    let a = s.plain("a");
    s.in_main(&["merge", "--ff-only", &a]);
    s.stream("s");
    s.git(&["rebase", "main"]);
    s.write("b", "b");
    let out = s.repo.cmd(&["commit", "-m", "b"]).output().unwrap();
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        text.contains(&format!("git checkout --detach {a}")),
        "{text}"
    );
    s.git(&["checkout", "--detach", &a]);
    let b = {
        s.repo.run(&["commit", "-m", "b"]);
        s.head()
    };
    assert_eq!(stored_records(&s.repo, &s.task), [a, b]);
}

impl Repo {
    fn watch_tasks(&self, args: &[&str]) -> Vec<serde_json::Value> {
        let out = self
            .cmd(&["watch", "--tasks", "--json", "--state-dir"])
            .arg(self.1.path().join("task-cursor"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|line| {
                let report: serde_json::Value = serde_json::from_str(line).unwrap();
                assert_eq!(report["command"], "watch");
                report["data"].clone()
            })
            .collect()
    }
}

#[test]
fn task_watch_wait_needs_the_requested_fact_on_the_requested_task() {
    let repo = Repo::new();
    let task = repo.run(&["task", "create", "planned"]);
    let other = repo.run(&["task", "create", "different"]);
    repo.run(&["task", "start", &other]);
    repo.watch_tasks(&["--once"]);
    let out = repo
        .cmd(&[
            "watch",
            "--tasks",
            "--until-event",
            &format!("task-started:{task},task-finished:{other},task-holder-changed:{other}"),
            "--timeout",
            "1s",
            "--state-dir",
        ])
        .arg(repo.1.path().join("task-cursor"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
}

#[test]
fn task_watch_wait_for_an_already_finished_task_with_a_new_or_used_cursor() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let id = repo.run(&["task", "create", "late waiter"]);
    let info: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &id, "--json"])).unwrap();
    repo.0 = info["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "ready"]);
    repo.run(&["task", "finish", "--save"]);
    repo.0 = main;
    let refs = repo.git(&["show-ref"]);
    let wait = |kind: &str| {
        repo.watch_tasks(&["--until-event", &format!("{kind}:{id}"), "--timeout", "1s"])
    };
    let initial = wait("task-finished");
    assert_eq!(initial.len(), 1);
    assert_eq!(initial[0]["kind"], "task-snapshot");
    for kind in [
        "task-created",
        "task-started",
        "task-finished",
        "task-saved",
    ] {
        assert!(wait(kind).is_empty(), "{kind}");
    }
    assert_eq!(repo.git(&["show-ref"]), refs);
}

#[test]
fn task_watch_wait_accepts_an_event_already_printed_by_once() {
    let repo = Repo::new();
    repo.watch_tasks(&["--once"]);
    let id = repo.run(&["task", "create", "seen once"]);
    repo.run(&["task", "start", &id]);
    assert_eq!(repo.watch_tasks(&["--once"]).len(), 3);
    let kind = format!("task-started:{id}");
    assert!(repo
        .watch_tasks(&["--until-event", &kind, "--timeout", "1s"])
        .is_empty());
}

#[test]
fn task_watch_wait_counts_a_reprinted_holder_event_without_a_state_predicate() {
    let repo = Repo::new();
    let cursor = repo.1.path().join("task-cursor");
    repo.watch_tasks(&["--once"]);
    let before = std::fs::read(cursor.join("state.json")).unwrap();
    let task = repo.run(&["task", "create", "pending stdout"]);
    repo.run(&["task", "start", &task]);
    let first = repo.watch_tasks(&["--once"]);
    assert_eq!(first[2]["kind"], "task-holder-changed");
    std::fs::write(cursor.join("state.json"), before).unwrap();
    let replayed = repo.watch_tasks(&["--until-event", "task-holder-changed", "--timeout", "1s"]);
    assert_eq!(replayed, first);
    assert!(repo.watch_tasks(&["--once"]).is_empty());
}

#[test]
fn task_watch_preserves_intermediate_steps_and_resumes_after_wait() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let initial = repo.watch_tasks(&["--once"]);
    assert_eq!(initial.len(), 1);
    let id = repo.run(&["task", "create", "tiny"]);
    let started: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &id, "--json"])).unwrap();
    repo.0 = started["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "one"]);
    repo.run(&["task", "finish", "--save"]);
    repo.0 = main;
    let refs = repo.git(&["show-ref"]);
    let until = format!("task-saved:{id}");
    let events = repo.watch_tasks(&["--until-event", &until, "--timeout", "2s"]);
    let kinds: Vec<_> = events
        .iter()
        .map(|event| event["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "task-created",
            "task-started",
            "task-holder-changed",
            "task-finished",
            "task-holder-changed",
            "task-saved"
        ]
    );
    for event in &events {
        assert_eq!(event["details"]["task"], id);
        assert!(event["details"]["state"]
            .as_str()
            .is_some_and(|s| s.len() == 40));
    }
    assert_eq!(events[2]["details"]["holder"], "starter");
    assert!(events[4]["details"]["holder"].is_null());
    assert_eq!(events[5]["details"]["revision"], 1);
    assert!(repo.watch_tasks(&["--once"]).is_empty());
    assert_eq!(repo.git(&["show-ref"]), refs);
    repo.run(&["task", "create", "later"]);
    let next = repo.watch_tasks(&["--once"]);
    assert_eq!(next.len(), 1);
    assert_eq!(next[0]["kind"], "task-created");
    assert_eq!(next[0]["seq"], events[5]["seq"].as_u64().unwrap() + 1);
}

#[test]
fn task_watch_replays_a_partial_journal_append_inside_one_state_commit() {
    let repo = Repo::new();
    let dir = repo.1.path().join("task-cursor");
    let id = repo.run(&["task", "create", "to resume"]);
    repo.watch_tasks(&["--once"]);
    let state = std::fs::read(dir.join("state.json")).unwrap();
    repo.run(&["task", "start", &id]);
    let first = repo.watch_tasks(&["--once"]);
    assert_eq!(first.len(), 2);
    let journal = dir.join("journal.jsonl");
    let original = std::fs::read_to_string(&journal).unwrap();
    // Simulate a stop after journalling the start, before the claim and state.
    let partial = original.lines().take(2).collect::<Vec<_>>().join("\n") + "\n";
    std::fs::write(&journal, partial).unwrap();
    std::fs::write(dir.join("state.json"), state).unwrap();
    let resumed = repo.watch_tasks(&["--once"]);
    assert_eq!(resumed.len(), 2);
    for (event, expected) in resumed.iter().zip(&first) {
        assert_eq!(event["id"], expected["id"]);
        assert_eq!(event["seq"], expected["seq"]);
    }
    assert!(repo.watch_tasks(&["--once"]).is_empty());
    assert_eq!(std::fs::read_to_string(journal).unwrap().lines().count(), 3);
}

#[test]
fn task_watch_rejects_a_rewind_and_another_selection_without_advancing() {
    let repo = Repo::new();
    let state = "refs/stw/v2/state";
    let initial = repo.git(&["rev-parse", state]);
    let task = repo.run(&["task", "create", "selected"]);
    let baseline = repo.watch_tasks(&["--once", "--task", &task]);
    assert_eq!(baseline[0]["kind"], "task-snapshot");
    let cursor = repo.1.path().join("task-cursor");
    let old = std::fs::read(cursor.join("state.json")).unwrap();
    repo.run(&["task", "create", "unrelated"]);
    assert!(!repo
        .cmd(&["watch", "--tasks", "--once", "--state-dir"])
        .arg(&cursor)
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(std::fs::read(cursor.join("state.json")).unwrap(), old);
    let tip = repo.git(&["rev-parse", state]);
    repo.git(&["update-ref", state, &initial]);
    let out = repo
        .cmd(&["watch", "--tasks", "--once", "--task", &task, "--state-dir"])
        .arg(&cursor)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(std::fs::read(cursor.join("state.json")).unwrap(), old);
    repo.git(&["update-ref", state, &tip]);
    repo.run(&["task", "start", &task]);
    let steps = repo.watch_tasks(&["--once", "--task", &task]);
    assert_eq!(steps.len(), 2);
    assert_eq!(steps[0]["kind"], "task-started");
    assert_eq!(steps[1]["kind"], "task-holder-changed");
    assert!(repo.watch_tasks(&["--once", "--task", &task]).is_empty());
}

#[test]
fn task_watch_uses_the_stored_lifecycle_and_never_a_commit_subject() {
    let repo = Repo::new();
    let task = repo.run(&["task", "create", "delivery"]);
    repo.watch_tasks(&["--once"]);
    let state = "refs/stw/v2/state";
    let head = repo.git(&["rev-parse", state]);
    let fake = repo.git(&[
        "commit-tree",
        &format!("{state}^{{tree}}"),
        "-p",
        &head,
        "-m",
        &format!("Land Task {task}"),
    ]);
    repo.git(&["update-ref", state, &fake]);
    assert!(repo.watch_tasks(&["--once"]).is_empty());
    let tip = alter_task(&repo, &task, |task| {
        task.lifecycle = stw::task_storage::Lifecycle::Landed
    });
    let events = repo.watch_tasks(&["--once"]);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "task-landed");
    assert_eq!(events[0]["details"]["task"], task);
    assert_eq!(events[0]["details"]["state"], tip);
    assert!(repo
        .watch_tasks(&[
            "--until-event",
            &format!("task-landed:{task}"),
            "--timeout",
            "1s"
        ])
        .is_empty());
    assert!(repo.watch_tasks(&["--once"]).is_empty());
}

#[test]
fn task_watch_recovers_the_cursor_from_the_journal_if_the_state_file_is_lost() {
    let repo = Repo::new();
    repo.watch_tasks(&["--once"]);
    let first = repo.run(&["task", "create", "seen"]);
    assert_eq!(repo.watch_tasks(&["--once"])[0]["details"]["task"], first);
    let next = repo.run(&["task", "create", "new"]);
    std::fs::remove_file(repo.1.path().join("task-cursor/state.json")).unwrap();
    let events = repo.watch_tasks(&["--once"]);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], "task-created");
    assert_eq!(events[0]["details"]["task"], next);
    assert!(repo.watch_tasks(&["--once"]).is_empty());
}

#[test]
fn task_watch_a_damaged_task_keeps_the_whole_cycle_pending() {
    let repo = Repo::new();
    repo.watch_tasks(&["--once"]);
    let state = "refs/stw/v2/state";
    let id = repo.run(&["task", "create", "good"]);
    let tip = repo.git(&["rev-parse", state]);
    let other = repo.run(&["task", "create", "bad"]);
    let broken = alter_task(&repo, &other, |task| {
        task.id = stw::task_storage::Id([0; 13])
    });
    let dir = repo.1.path().join("task-cursor");
    let out = repo
        .cmd(&["watch", "--tasks", "--once", "--state-dir"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(
        std::fs::read_to_string(dir.join("journal.jsonl"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    repo.git(&["update-ref", state, &tip, &broken]);
    let events = repo.watch_tasks(&["--once"]);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["details"]["task"], id);
    assert!(repo.watch_tasks(&["--once"]).is_empty());
}

#[test]
fn task_watch_proof_filters_other_tasks() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let a = repo.run(&["task", "create", "waiting"]);
    let b = repo.run(&["task", "create", "other"]);
    repo.watch_tasks(&["--once"]);
    let info: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &b, "--json"])).unwrap();
    repo.0 = info["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "ready"]);
    repo.run(&["task", "finish", "--save"]);
    repo.0 = main;
    let out = repo
        .cmd(&[
            "watch",
            "--tasks",
            "--until-event",
            &format!("task-finished:{a}"),
            "--timeout",
            "1s",
            "--state-dir",
        ])
        .arg(repo.1.path().join("task-cursor"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(
        printed.contains("task-finished") && printed.contains(&b),
        "{printed}"
    );
}

#[test]
fn task_watch_proof_requires_the_finished_record() {
    let mut repo = Repo::new();
    let main = repo.0.clone();
    let id = repo.run(&["task", "create", "broken finish"]);
    repo.watch_tasks(&["--once"]);
    let info: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &id, "--json"])).unwrap();
    repo.0 = info["worktree"].as_str().unwrap().into();
    repo.git(&["commit", "--allow-empty", "-m", "one"]);
    let missing = repo.git(&["rev-parse", "HEAD"]);
    repo.git(&["commit", "--allow-empty", "-m", "two"]);
    repo.run(&["task", "finish"]);
    repo.0 = main;
    let path = repo
        .0
        .join(".git/objects")
        .join(&missing[..2])
        .join(&missing[2..]);
    std::fs::remove_file(path).unwrap();
    let out = repo
        .cmd(&["watch", "--tasks", "--once", "--state-dir"])
        .arg(repo.1.path().join("task-cursor"))
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&out.stdout);
    assert!(!out.status.success() && error.contains(&missing), "{out:?}");
}

fn interrupted_task_poll(
    repo: &Repo,
    workspace: bool,
    mode: &str,
) -> (std::path::PathBuf, Command) {
    let dir = repo.1.path().join(format!("pipe-{workspace}-{mode}"));
    let mut watch = repo.cmd(&["watch", "--tasks", mode, "--state-dir"]);
    watch.arg(&dir);
    if workspace {
        watch.arg("--workspace");
    }
    (dir, watch)
}

fn fail_task_output(watch: &mut Command) {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let out = watch
        .stdout(std::process::Stdio::from(writer))
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
}

#[test]
fn task_watch_replays_an_unconfirmed_first_inbox_after_a_closed_pipe() {
    let repo = Repo::new();
    for workspace in [true, false] {
        for mode in ["--json", "--human"] {
            let agent = format!("reader{}{}", workspace, &mode[2..]);
            repo.run(&["message", "send", "--to", &agent, "-m", "first inbox"]);
            let (dir, mut first) = interrupted_task_poll(&repo, workspace, mode);
            fail_task_output(first.args(["--for", &agent, "--once"]));
            let journal = std::fs::read_to_string(dir.join("journal.jsonl")).unwrap();
            assert!(journal.contains("first inbox"), "{journal}");
            let (_, mut retry) = interrupted_task_poll(&repo, workspace, mode);
            let result = retry
                .args([
                    "--for",
                    &agent,
                    "--until-event",
                    "message-posted",
                    "--timeout",
                    "1s",
                ])
                .output()
                .unwrap();
            assert!(
                result.status.success()
                    && String::from_utf8_lossy(&result.stdout).contains("first inbox"),
                "{workspace} {mode} {result:?}"
            );
        }
    }
}

#[test]
fn interactive_rebase_reconciles_assigned_and_plain_git_records() {
    let mut failed = Vec::new();
    for assigned in [false, true] {
        for (case, todo) in [
            ("pick", "true"),
            ("reword", "sed -i.bak 2s/^pick/reword/"),
            ("edit", "sed -i.bak 2s/^pick/edit/"),
            ("amend", "sed -i.bak 2s/^pick/edit/"),
            ("extra", "sed -i.bak 2s/^pick/edit/"),
            ("squash", "sed -i.bak 2s/^pick/squash/"),
            ("fixup", "sed -i.bak 2s/^pick/fixup/"),
            ("fixup -C", "sed -i.bak '2s/^pick/fixup -C/'"),
            ("drop", "sed -i.bak 2s/^pick/drop/"),
            ("reorder", "sed -i.bak '1{h;d;};2G'"),
            ("break", "sed -i.bak '2s/^/break\\n/'"),
            ("exec", "sed -i.bak '2s/^/exec git status --short\\n/'"),
            ("continue", "true"),
            ("skip", "true"),
            ("abort", "true"),
            ("autosquash", "true"),
            ("cherry-continue", "true"),
            ("cherry-commit", "true"),
            ("edit-staged", "sed -i.bak 2s/^pick/edit/"),
            ("conflict-squash", "sed -i.bak 2s/^pick/squash/"),
            ("conflict-fixup", "sed -i.bak 2s/^pick/fixup/"),
            ("conflict-fixup-C", "sed -i.bak '2s/^pick/fixup -C/'"),
        ] {
            let name = format!("{case}, assigned={assigned}");
            let finish = if assigned {
                &["task", "finish", "--save"][..]
            } else {
                &["task", "finish"][..]
            };
            check(&mut failed, &name, finish, |s| {
                for file in ["alpha", "beta", "gamma"] {
                    s.write(file, file);
                    let subject = if case == "autosquash" && file == "gamma" {
                        "fixup! alpha"
                    } else {
                        file
                    };
                    if assigned {
                        s.repo.run(&["commit", "-m", subject]);
                    } else {
                        s.git(&["commit", "-m", subject]);
                    }
                }
                let cherry = case.starts_with("cherry-");
                let fold = case.starts_with("conflict-");
                let conflict = fold || cherry || matches!(case, "continue" | "skip" | "abort");
                if cherry {
                    s.in_main(&["switch", "-c", "side"]);
                }
                if conflict {
                    std::fs::write(s.main.join("beta"), "upstream").unwrap();
                    s.in_main(&["add", "beta"]);
                    s.in_main(&["commit", "-m", "upstream"]);
                } else {
                    s.stream("upstream");
                }
                let mut rebase = Command::new("git");
                rebase
                    .current_dir(&s.tree)
                    .env("GIT_SEQUENCE_EDITOR", todo)
                    .env("GIT_EDITOR", "sed -i.bak 1s/$/modified/")
                    .args(["rebase", "-i"]);
                if case == "autosquash" {
                    rebase.arg("--autosquash");
                }
                let out = if cherry {
                    s.in_main(&["switch", "main"]);
                    Command::new("git")
                        .current_dir(&s.tree)
                        .args(["cherry-pick", "side"])
                        .output()
                        .unwrap()
                } else {
                    rebase.arg("main").output().unwrap()
                };
                assert_eq!(!out.status.success(), conflict, "{out:?}");
                match case {
                    "cherry-continue" | "cherry-commit" => {
                        s.write("beta", "resolved");
                        if case == "cherry-commit" {
                            s.git(&["commit", "--no-edit"]);
                        } else {
                            s.git(&["cherry-pick", "--continue"]);
                        }
                    }
                    "edit-staged" => {
                        s.write("beta", "edited");
                        s.git(&["rebase", "--continue"]);
                    }
                    _ if fold => {
                        s.write("beta", "beta");
                        s.git(&["rebase", "--continue"]);
                    }
                    "continue" => {
                        s.write("beta", "resolved");
                        s.git(&["rebase", "--continue"]);
                    }
                    "abort" | "skip" => {
                        s.git(&["rebase", &format!("--{case}")]);
                    }
                    "break" | "edit" | "amend" | "extra" => {
                        assert!(s
                            .tree
                            .join(s.git(&["rev-parse", "--git-path", "rebase-merge"]))
                            .is_dir());
                        if case == "amend" {
                            s.write("beta", "edited");
                            s.git(&["commit", "--amend", "--no-edit"]);
                        }
                        if case == "extra" {
                            s.plain("extra");
                        }
                        s.git(&["rebase", "--continue"]);
                    }
                    _ => {}
                }
                if assigned && matches!(case, "drop" | "skip") {
                    return words(&["Record", "missing"]);
                }
                if cherry || fold || case == "edit-staged" {
                    s.write("later", "later");
                    s.repo.run(&["add", "later"]);
                    s.repo.run(&["commit", "-m", "later"]);
                    assert_eq!(s.git(&["show", "HEAD:later"]), "later");
                }
                let ids = s.git(&["rev-list", "--reverse", "main..HEAD"]);
                let count = match case {
                    "drop" | "skip" | "squash" | "fixup" | "fixup -C" | "autosquash" => 2,
                    "extra" | "edit-staged" => 4,
                    "cherry-continue" | "cherry-commit" => 5,
                    _ => 3,
                };
                assert_eq!(ids.lines().count(), count);
                Want::Stored(ids.lines().map(str::to_owned).collect())
            });
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn task_watch_for_keeps_own_finish_and_addressed_messages_only() {
    let repo = Repo::new();
    let send = |to: &str, body: &str| repo.run(&["message", "send", "--to", to, "-m", body]);
    send("starter", "waiting");
    send("unrelated", "other");
    let first = repo.watch_tasks(&["--once", "--for", "starter"]);
    assert_eq!(first.len(), 2, "{first:?}");
    assert_eq!(first[1]["details"]["detail"]["text"], "waiting");
    let own = repo.run(&["task", "create", "own"]);
    let info: serde_json::Value =
        serde_json::from_str(&repo.run(&["task", "start", &own, "--json"])).unwrap();
    let cwd = std::path::Path::new(info["worktree"].as_str().unwrap());
    repo.git(&[
        "-C",
        cwd.to_str().unwrap(),
        "commit",
        "--allow-empty",
        "-m",
        "own work",
    ]);
    assert!(repo
        .cmd(&["task", "finish"])
        .current_dir(cwd)
        .output()
        .unwrap()
        .status
        .success());
    repo.run(&["task", "save", &own]);
    let other = repo.run(&["task", "create", "different"]);
    assert!(repo
        .cmd(&["task", "start", &other])
        .env("STW_ACTOR", "unrelated")
        .output()
        .unwrap()
        .status
        .success());
    send("unrelated", "ignore");
    send("starter", "now");
    let events = repo.watch_tasks(&["--once", "--for", "starter"]);
    let mut kinds = Vec::new();
    for event in &events {
        if event["kind"] == "message-posted" {
            assert_eq!(event["details"]["detail"]["text"], "now");
        } else {
            assert_eq!(event["details"]["task"], own, "{event}");
        }
        kinds.push(event["kind"].as_str().unwrap());
    }
    assert_eq!(
        kinds,
        [
            "task-started",
            "task-holder-changed",
            "task-finished",
            "task-holder-changed",
            "task-saved",
            "message-posted"
        ]
    );
    assert!(repo.watch_tasks(&["--once", "--for", "starter"]).is_empty());
    assert!(!repo
        .cmd(&[
            "watch",
            "--tasks",
            "--once",
            "--for",
            "unrelated",
            "--state-dir"
        ])
        .arg(repo.1.path().join("task-cursor"))
        .output()
        .unwrap()
        .status
        .success());
}

fn task_workspace(repo: &Repo) -> std::path::PathBuf {
    repo.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "./",
        "module",
    ]);
    repo.git(&["commit", "-m", "workspace"]);
    repo.git(&["-C", "module", "config", "user.name", "Example"]);
    repo.git(&[
        "-C",
        "module",
        "config",
        "user.email",
        "example@example.test",
    ]);
    repo.0.join("module")
}

fn register_module(repo: &Repo) {
    repo.git(&[
        "-C",
        "module",
        "fetch",
        "origin",
        "refs/stw/v2/state:refs/stw/v2/state",
    ]);
}

#[test]
fn task_watch_workspace_keeps_each_repository_cursor_through_a_read_error() {
    let repo = Repo::new();
    let sub = task_workspace(&repo);
    let in_sub = |args: &[&str]| {
        let out = repo.cmd(args).current_dir(&sub).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let watch = || repo.watch_tasks(&["--workspace", "--once"]);
    let first = watch();
    assert_eq!(first.len(), 2, "{first:?}");
    assert!(
        first
            .iter()
            .any(|e| e["kind"] == "watch-error" && e["repo"] == "module"),
        "{first:?}"
    );
    assert!(
        first
            .iter()
            .any(|e| e["kind"] == "task-snapshot" && e["repo"] == "repo"),
        "{first:?}"
    );
    let root_task = repo.run(&["task", "create", "root before repair"]);
    let next = watch();
    assert!(
        next.iter()
            .any(|e| e["repo"] == "repo" && e["details"]["task"] == root_task),
        "{next:?}"
    );
    register_module(&repo);
    assert!(watch()
        .iter()
        .any(|e| e["kind"] == "task-snapshot" && e["repo"] == "module"));
    let sub_task = in_sub(&["task", "create", "child"]);
    let module_git = sub.join(".git");
    let parked = sub.join("broken");
    std::fs::rename(&module_git, &parked).unwrap();
    std::fs::write(&module_git, "gitdir: missing\n").unwrap();
    repo.run(&[
        "message",
        "send",
        "--to",
        "other",
        "-m",
        "root still active",
    ]);
    let broken = watch();
    assert!(
        broken
            .iter()
            .any(|e| e["kind"] == "watch-error" && e["repo"] == "module"),
        "{broken:?}"
    );
    assert!(
        broken
            .iter()
            .any(|e| e["kind"] == "message-posted" && e["repo"] == "repo"),
        "{broken:?}"
    );
    std::fs::rename(&parked, &module_git).unwrap();
    let later = watch();
    assert!(
        later
            .iter()
            .any(|e| e["repo"] == "module" && e["details"]["task"] == sub_task),
        "{later:?}"
    );
    assert!(later.iter().all(|e| e["repo"] == "module"), "{later:?}");
    assert!(watch().is_empty());
    std::fs::remove_file(repo.1.path().join("task-cursor/state.json")).unwrap();
    assert!(watch().is_empty());
}

#[test]
fn task_watch_human_names_the_task_and_the_message_participants() {
    let repo = Repo::new();
    let watch = || {
        let out = repo
            .cmd(&["watch", "--tasks", "--once", "--human", "--state-dir"])
            .arg(repo.1.path().join("human"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    watch();
    let id = repo.run(&["task", "create", "blue lantern"]);
    repo.run(&[
        "message",
        "send",
        "--to",
        "reader",
        "--task",
        &id,
        "-m",
        "line one\nline two",
    ]);
    let text = watch();
    let task = text
        .lines()
        .find(|line| line.contains("task-created"))
        .unwrap();
    assert!(
        task.contains(&id) && task.contains("blue lantern"),
        "{text}"
    );
    let msg = text
        .lines()
        .find(|line| line.contains("message-posted"))
        .unwrap();
    for field in ["starter", "reader", "line one", "line two", &id] {
        assert!(msg.contains(field), "{text}");
    }
    assert_eq!(text.lines().count(), 2, "{text}");
}

#[test]
fn task_watch_waits_for_existing_and_live_messages_and_resumes_after_a_stop() {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;

    let repo = Repo::new();
    for mode in ["--human", "--json"] {
        let watch = |agent: &str| {
            let mut command = repo.cmd(&["watch", "--tasks", mode, "--for", agent, "--state-dir"]);
            command.arg(repo.1.path().join(format!("{agent}{mode}")));
            command
        };
        let send =
            |agent: &str, body: &str| repo.run(&["message", "send", "--to", agent, "-m", body]);
        let wait = ["--until-event", "message-posted", "--timeout", "10s"];
        let early = format!("early{}", &mode[2..]);
        send(&early, "before-wait");
        let before = watch(&early).args(wait).output().unwrap();
        assert!(
            before.status.success()
                && String::from_utf8_lossy(&before.stdout).contains("before-wait"),
            "{before:?}"
        );

        let agent = format!("live{}", &mode[2..]);
        let mut child = watch(&agent)
            .args(wait)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Seeing the first snapshot proves that the initial inbox scan has returned.
        let mut first = String::new();
        BufReader::new(child.stdout.as_mut().unwrap())
            .read_line(&mut first)
            .unwrap();
        assert!(first.contains("task-snapshot"), "{first}");
        send(&agent, "during-wait");
        let during = child.wait_with_output().unwrap();
        assert!(
            during.status.success()
                && String::from_utf8_lossy(&during.stdout).contains("during-wait"),
            "{during:?}"
        );

        // Stop after the first visible delivery. It may be replayed, but the
        // next pending messages must arrive even when the process was killed.
        let mut stream = watch(&agent)
            .args(["--stream", "--max-idle", "15s"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        send(&agent, "stop-here");
        let mut line = String::new();
        BufReader::new(stream.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.contains("stop-here"), "{line}");
        stream.kill().unwrap();
        stream.wait().unwrap();
        for body in ["after-stop-a", "after-stop-b"] {
            send(&agent, body);
        }
        let restart = watch(&agent).arg("--once").output().unwrap();
        assert!(restart.status.success(), "{restart:?}");
        let lines = String::from_utf8(restart.stdout).unwrap();
        for body in ["after-stop-a", "after-stop-b"] {
            assert!(lines.contains(body), "{lines}");
        }
    }
}

#[test]
fn task_watch_workspace_delivers_the_whole_batch_to_one_reader() {
    let repo = Repo::new();
    let module = task_workspace(&repo);
    register_module(&repo);
    for mode in ["--json", "--human"] {
        let agent = format!("reader{}", &mode[2..]);
        let read = || {
            let out = repo
                .cmd(&[
                    "watch",
                    "--tasks",
                    "--workspace",
                    "--once",
                    mode,
                    "--for",
                    &agent,
                    "--state-dir",
                ])
                .arg(repo.1.path().join(&agent))
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let first = read();
        assert_eq!(
            first
                .lines()
                .filter(|line| line.contains("task-snapshot"))
                .count(),
            2,
            "{first}"
        );
        let mut expected = Vec::new();
        for (dir, name) in [(&repo.0, "repo"), (&module, "module")] {
            let item = repo
                .cmd(&["task", "create", name, "--start", "--json"])
                .current_dir(dir)
                .env("STW_ACTOR", &agent)
                .output()
                .unwrap();
            assert!(item.status.success(), "{item:?}");
            let task: serde_json::Value = serde_json::from_slice(&item.stdout).unwrap();
            let id = task["id"].as_str().unwrap();
            expected.push((name, "task-started", id.to_owned()));
            for n in 1..=2 {
                let body = format!("body-{name}-{n}");
                let sent = repo
                    .cmd(&["message", "send", "--to", &agent, "--task", id, "-m", &body])
                    .current_dir(dir)
                    .output()
                    .unwrap();
                assert!(sent.status.success(), "{sent:?}");
                expected.push((name, "message-posted", body));
            }
        }
        let lines = read();
        for (name, kind, key) in expected {
            assert!(
                lines.lines().any(|line| {
                    if mode == "--human" {
                        return line.split_whitespace().nth(1) == Some(name)
                            && line.contains(kind)
                            && line.contains(&key);
                    }
                    let row: serde_json::Value = serde_json::from_str(line).unwrap();
                    let event = &row["data"];
                    event["repo"] == name
                        && event["kind"] == kind
                        && (event["details"]["task"] == key
                            || event["details"]["detail"]["text"] == key)
                }),
                "{name} {kind} {key}: {lines}"
            );
        }
        assert!(read().is_empty());
    }
}
