#[path = "common/isolate.rs"]
mod isolate;
use std::path::PathBuf;
use std::process::{Command, Output};
use stw::task_storage::{Document, Entry, Lifecycle};

/// A registered repository and one Task, in temporary directories only. `author` starts it, `second` takes over.
struct Repo {
    main: PathBuf,
    temp: tempfile::TempDir,
}

struct Task {
    id: String,
    worktree: PathBuf,
}

fn text(out: &[u8]) -> String {
    String::from_utf8_lossy(out).trim().to_owned()
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?} {out:?}");
    text(&out.stdout)
}

fn stw(dir: &std::path::Path, actor: &str, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command.current_dir(dir).env("STW_ACTOR", actor).args(args);
    command
}

impl Repo {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let main = temp.path().join("repo");
        std::fs::create_dir(&main).unwrap();
        // The program names checkouts by their real path, and the temporary folder may be behind a link.
        let main = main.canonicalize().unwrap();
        git(&main, &["init", "-b", "main"]);
        git(&main, &["config", "user.name", "Example"]);
        git(&main, &["config", "user.email", "example@example.test"]);
        git(&main, &["commit", "--allow-empty", "-m", "first"]);
        let repo = Self { main, temp };
        repo.ok(&["init"]);
        repo
    }
    fn out(&self, args: &[&str]) -> Output {
        stw(&self.main, "author", args).output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let out = self.out(args);
        assert!(out.status.success(), "{args:?} {out:?}");
        text(&out.stdout)
    }
    fn refused(&self, args: &[&str], why: &str) {
        refused(stw(&self.main, "author", args), why, &self.main);
    }
    fn state(&self) -> String {
        git(&self.main, &["rev-parse", "refs/stw/v2/state"])
    }
    fn start(&self) -> Task {
        let id = self.ok(&["task", "create", "reworked"]);
        let info: serde_json::Value =
            serde_json::from_str(&self.ok(&["task", "start", &id, "--json"])).unwrap();
        Task {
            id,
            worktree: info["worktree"].as_str().unwrap().into(),
        }
    }
    /// A Task with one Record, finished and saved as revision 1.
    fn saved(&self) -> Task {
        let task = self.start();
        task.record("one");
        assert_eq!(
            task.ok(&["task", "finish", "--save"]),
            format!("{}/1", task.id)
        );
        task
    }
    fn overview(&self, id: &str) -> String {
        let value: serde_json::Value =
            serde_json::from_str(&self.ok(&["status", "--json"])).unwrap();
        let tasks = value["data"]["tasks"].as_array().unwrap();
        let task = tasks.iter().find(|task| task["id"] == id).unwrap();
        task["state"].as_str().unwrap().to_owned()
    }
}

/// A refusal says why and leaves every ref as it was.
fn refused(mut command: Command, why: &str, main: &std::path::Path) {
    let before = git(main, &["show-ref"]);
    let out = command.output().unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(text(&out.stderr).contains(why), "{why}: {out:?}");
    assert_eq!(git(main, &["show-ref"]), before);
}

impl Task {
    fn binding(&self) -> PathBuf {
        PathBuf::from(git(&self.worktree, &["rev-parse", "--absolute-git-dir"]))
            .join("stw-task-binding")
    }
    fn out(&self, args: &[&str]) -> Output {
        stw(&self.worktree, "author", args).output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let out = self.out(args);
        assert!(out.status.success(), "{args:?} {out:?}");
        text(&out.stdout)
    }
    fn record(&self, name: &str) {
        std::fs::write(self.worktree.join(name), name).unwrap();
        self.ok(&["add", name]);
        self.ok(&["commit", "-m", name]);
    }
    fn head(&self) -> String {
        git(&self.worktree, &["rev-parse", "HEAD"])
    }
}

fn json(out: &str) -> serde_json::Value {
    serde_json::from_str(out).unwrap()
}

/// Store the Task with another lifecycle, as no command of this version can.
fn close(repo: &Repo, id: &str, lifecycle: Lifecycle) {
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let spec = format!("refs/stw/v2/state:{path}");
    let raw = Command::new("git")
        .current_dir(&repo.main)
        .args(["cat-file", "blob", &spec])
        .output()
        .unwrap()
        .stdout;
    let Entry::Task(mut task) = Document::read(&raw).unwrap().entry().unwrap().clone() else {
        panic!("not a Task");
    };
    task.lifecycle = lifecycle;
    let file = repo.temp.path().join("task.cbor");
    std::fs::write(&file, Entry::Task(task).bytes().unwrap()).unwrap();
    let blob = git(&repo.main, &["hash-object", "-w", file.to_str().unwrap()]);
    let index = repo.temp.path().join("index");
    let with_index = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo.main)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        text(&out.stdout)
    };
    with_index(&["read-tree", "refs/stw/v2/state"]);
    let entry = format!("100644,{blob},{path}");
    with_index(&["update-index", "--add", "--cacheinfo", &entry]);
    let tree = with_index(&["write-tree"]);
    let commit = git(
        &repo.main,
        &["commit-tree", &tree, "-p", "refs/stw/v2/state", "-m", "x"],
    );
    git(&repo.main, &["update-ref", "refs/stw/v2/state", &commit]);
}

/// A result of `task take --json`, checked against its contract.
fn contract(out: &str) -> serde_json::Value {
    let schema = json(include_str!("../schema/cli/1/task-take.json"));
    let value = json(out);
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&value), "{value}");
    value
}

fn second(dir: &std::path::Path, args: &[&str]) -> String {
    let out = stw(dir, "second", args).output().unwrap();
    assert!(out.status.success(), "{args:?} {out:?}");
    text(&out.stdout)
}

#[test]
fn a_finishes_b_takes_over_and_reopens_and_both_are_contributors() {
    let repo = Repo::new();
    let task = repo.saved();
    let head = task.head();
    refused(
        stw(&repo.main, "second", &["task", "reopen", &task.id]),
        "stw task take",
        &repo.main,
    );
    let taken = contract(&second(&repo.main, &["task", "take", &task.id, "--json"]));
    assert_eq!(taken["outcome"], "taken");
    assert_eq!(taken["from"], "author");
    assert_eq!(taken["task_state"], "finished");
    assert_eq!(taken["worktree"], task.worktree.to_str().unwrap());
    assert_eq!(repo.overview(&task.id), "finished");
    assert_eq!(task.head(), head);
    // The author of the finish no longer may, the new holder may.
    repo.refused(&["task", "reopen", &task.id], "taken over by second");
    assert!(second(&repo.main, &["task", "reopen", &task.id]).starts_with("reopened "));
    std::fs::write(task.worktree.join("two"), "two").unwrap();
    second(&task.worktree, &["add", "two"]);
    second(&task.worktree, &["commit", "-m", "two"]);
    assert_eq!(
        second(&task.worktree, &["task", "finish", "--save"]),
        format!("{}/2", task.id)
    );
    let shown = json(&repo.ok(&["task", "show", &task.id, "--json"]));
    assert_eq!(
        shown["task"]["contributors"],
        serde_json::json!(["author", "second"])
    );
    assert!(repo
        .ok(&["task", "show", &task.id])
        .contains("\nContributors:\n  author\n  second\n"));
}

#[test]
fn a_running_task_is_taken_with_its_work_and_the_earlier_author_cannot_write() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    std::fs::write(task.worktree.join("draft"), "unsaved").unwrap();
    let head = task.head();
    let taken = contract(&second(&repo.main, &["task", "take", &task.id, "--json"]));
    assert_eq!(taken["from"], "author");
    assert_eq!(taken["task_state"], "in-work");
    assert_eq!(taken["worktree"], task.worktree.to_str().unwrap());
    assert_eq!(task.head(), head);
    assert_eq!(
        std::fs::read_to_string(task.worktree.join("draft")).unwrap(),
        "unsaved"
    );
    std::fs::write(task.worktree.join("one"), "changed").unwrap();
    for args in [
        &["commit", "--tracked", "-m", "two"][..],
        &["amend", "--tracked"][..],
        &["reword", "-m", "other"][..],
        &["task", "finish"][..],
    ] {
        refused(
            stw(&task.worktree, "author", args),
            &format!("stw task take {}", task.id),
            &repo.main,
        );
    }
    repo.refused(&["task", "reopen", &task.id], "stw task take");
    second(&task.worktree, &["add", "draft"]);
    second(&task.worktree, &["commit", "--tracked", "-m", "two"]);
    second(&task.worktree, &["task", "finish"]);
}

#[test]
fn taking_ones_own_task_writes_nothing_and_it_can_be_taken_back() {
    let repo = Repo::new();
    let task = repo.saved();
    let before = repo.state();
    let own = contract(&repo.ok(&["task", "take", &task.id, "--json"]));
    assert_eq!(own["outcome"], "already-yours");
    assert_eq!(repo.state(), before);
    second(&repo.main, &["task", "take", &task.id]);
    let state = repo.state();
    assert!(second(&repo.main, &["task", "take", &task.id]).starts_with("already yours "));
    assert_eq!(repo.state(), state);
    assert!(repo
        .ok(&["task", "take", &task.id])
        .starts_with("taken over "));
    let shown = json(&repo.ok(&["task", "show", &task.id, "--json"]));
    assert_eq!(
        shown["task"]["contributors"],
        serde_json::json!(["second", "author"])
    );
}

#[test]
fn a_task_without_work_or_already_ended_is_not_taken() {
    let repo = Repo::new();
    let planned = repo.ok(&["task", "create", "planned"]);
    refused(
        stw(&repo.main, "second", &["task", "take", &planned]),
        "has not been started",
        &repo.main,
    );
    refused(
        stw(
            &repo.main,
            "second",
            &["task", "take", "0000000000000000000ZZ"],
        ),
        "no Task",
        &repo.main,
    );
    let task = repo.saved();
    refused(
        stw(&repo.main, "unknown", &["task", "take", &task.id]),
        "STW_ACTOR",
        &repo.main,
    );
    close(&repo, &task.id, Lifecycle::Landed);
    refused(
        stw(&repo.main, "second", &["task", "take", &task.id]),
        "has landed",
        &repo.main,
    );
}

#[test]
fn a_take_waits_for_a_finish_that_is_still_running() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    let gate = repo.temp.path().join("gate");
    std::fs::create_dir(&gate).unwrap();
    let spawn = |mut command: Command| {
        command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let mut finish = stw(&task.worktree, "author", &["task", "finish"]);
    finish.env("STW_TEST_FINISH_GATE", &gate);
    let finish = spawn(finish);
    let ready = gate.join(format!("{}.ready", task.id));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready.exists() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let mut take = spawn(stw(
        &repo.main,
        "second",
        &["task", "take", &task.id, "--json"],
    ));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(take.try_wait().unwrap().is_none(), "the take did not wait");
    std::fs::write(gate.join("release"), "").unwrap();
    let finished = finish.wait_with_output().unwrap();
    assert!(finished.status.success(), "{finished:?}");
    let taken = take.wait_with_output().unwrap();
    assert!(taken.status.success(), "{taken:?}");
    assert_eq!(contract(&text(&taken.stdout))["task_state"], "finished");
}

#[test]
fn the_watcher_tells_a_take_of_a_finished_and_of_a_running_task() {
    let repo = Repo::new();
    let finished = repo.saved();
    let running = repo.start();
    let cursor = repo.temp.path().join("cursor");
    let watch = || -> Vec<serde_json::Value> {
        let out = stw(
            &repo.main,
            "author",
            &["watch", "--tasks", "--json", "--state-dir"],
        )
        .arg(&cursor)
        .args(["--once", "--for", "author"])
        .output()
        .unwrap();
        assert!(out.status.success(), "{out:?}");
        text(&out.stdout)
            .lines()
            .map(|line| json(line)["data"].clone())
            .collect()
    };
    watch();
    second(&repo.main, &["task", "take", &finished.id]);
    second(&repo.main, &["task", "take", &running.id]);
    let told: Vec<_> = watch()
        .iter()
        .map(|event| {
            assert_eq!(event["kind"], "task-holder-changed", "{event}");
            event["details"].to_string()
        })
        .collect();
    assert_eq!(told.len(), 2, "{told:?}");
    for details in told {
        assert!(
            details.contains("author") && details.contains("second"),
            "{details}"
        );
    }
}

#[test]
fn a_half_reopened_task_is_taken_with_its_checkout_named_and_then_bound() {
    let repo = Repo::new();
    let task = repo.saved();
    let out = stw(&repo.main, "author", &["task", "reopen", &task.id])
        .env("STW_UNDO_KILL_AT", "after-task-reopen")
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert!(!task.binding().exists());
    let taken = contract(&second(&repo.main, &["task", "take", &task.id, "--json"]));
    assert_eq!(taken["task_state"], "in-work");
    assert_eq!(taken["worktree"], task.worktree.to_str().unwrap());
    assert!(taken["notes"].to_string().contains("not bound"), "{taken}");
    second(&repo.main, &["task", "reopen", &task.id]);
    assert!(task.binding().exists());
}

#[test]
fn a_start_of_a_running_task_of_another_author_names_take() {
    let repo = Repo::new();
    let task = repo.start();
    refused(
        stw(&repo.main, "second", &["task", "start", &task.id]),
        &format!("stw task take {}", task.id),
        &repo.main,
    );
    let out = repo.out(&["task", "start", &task.id]);
    assert!(!text(&out.stderr).contains("task take"), "{out:?}");
}
