#[path = "common/isolate.rs"]
mod isolate;
use std::path::PathBuf;
use std::process::{Command, Output};
use stw::task_storage::{Document, Entry, Lifecycle};

/// A registered repository and one Task, in temporary directories only.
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
    fn binding(&self) -> PathBuf {
        PathBuf::from(git(&self.worktree, &["rev-parse", "--absolute-git-dir"]))
            .join("stw-task-binding")
    }
}

fn json(out: &str) -> serde_json::Value {
    serde_json::from_str(out).unwrap()
}

/// A result of `task reopen --json`, checked against its contract.
fn contract(out: &str) -> serde_json::Value {
    let schema = json(include_str!("../schema/cli/1/task-reopen.json"));
    let value = json(out);
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&value), "{value}");
    value
}

#[test]
fn a_reopened_task_takes_records_again_and_its_revisions_stay() {
    let repo = Repo::new();
    let task = repo.saved();
    let head = task.head();
    let revisions = || {
        git(
            &repo.main,
            &[
                "rev-parse",
                &format!("refs/stw/v2/state:revisions/{}", task.id),
            ],
        )
    };
    let saved = revisions();
    assert_eq!(repo.overview(&task.id), "finished");
    assert!(repo
        .ok(&["task", "reopen", &task.id])
        .starts_with("reopened "));
    // No Revision, no Record and nothing of the checkout is changed.
    assert_eq!(revisions(), saved);
    assert_eq!(task.head(), head);
    assert_eq!(repo.overview(&task.id), "in-work");
    for args in [
        &["task", "list", "--json"][..],
        &["task", "show", &task.id, "--json"][..],
    ] {
        let shown = repo.ok(args);
        assert!(shown.contains("\"in-work\""), "{shown}");
        assert!(!shown.contains("\"finished"), "{shown}");
    }

    task.record("two");
    std::fs::write(task.worktree.join("two"), "amended").unwrap();
    task.ok(&["amend", "--tracked"]);
    task.ok(&["reword", "-m", "two, reworded"]);
    assert_eq!(
        task.ok(&["task", "finish", "--save"]),
        format!("{}/2", task.id)
    );
    // The older finish and revision stay readable, and a second round counts on.
    for number in [1, 2] {
        git(
            &repo.main,
            &[
                "cat-file",
                "-e",
                &format!(
                    "refs/stw/v2/state:revisions/{}/numbers/{number}.cbor",
                    task.id
                ),
            ],
        );
    }
    assert_eq!(
        git(
            &repo.main,
            &[
                "ls-tree",
                "--name-only",
                "refs/stw/v2/state",
                &format!("finished/{}/events/", task.id)
            ]
        )
        .lines()
        .count(),
        2
    );
    repo.ok(&["task", "reopen", &task.id]);
    task.record("three");
    assert_eq!(
        task.ok(&["task", "finish", "--save"]),
        format!("{}/3", task.id)
    );
    // Reopened and finished without a change is the same revision.
    repo.ok(&["task", "reopen", &task.id]);
    assert_eq!(
        task.ok(&["task", "finish", "--no-change", "--save"]),
        format!("{}/3", task.id)
    );
    git(
        &repo.main,
        &["merge-base", "--is-ancestor", &head, "refs/stw/v2/state"],
    );
}

#[test]
fn a_dry_run_writes_nothing_and_an_open_task_is_only_named() {
    let repo = Repo::new();
    let task = repo.saved();
    let before = git(&repo.main, &["show-ref"]);
    let dry = contract(&repo.ok(&["task", "reopen", &task.id, "--dry-run", "--json"]));
    assert_eq!(dry["command"], "task reopen");
    assert_eq!(dry["schema_version"], 1);
    assert_eq!(dry["outcome"], "would-reopen");
    assert_eq!(dry["head"], task.head());
    assert_eq!(git(&repo.main, &["show-ref"]), before);
    assert!(!task.binding().exists());

    let done = contract(&repo.ok(&["task", "reopen", &task.id, "--json"]));
    assert_eq!(done["outcome"], "reopened");
    assert_eq!(done["worktree"], task.worktree.to_str().unwrap());
    let state = repo.state();
    let again = contract(&repo.ok(&["task", "reopen", &task.id, "--json"]));
    assert_eq!(again["outcome"], "already-open");
    assert!(repo
        .ok(&["task", "reopen", &task.id])
        .starts_with("already open "));
    assert_eq!(repo.state(), state);
}

#[test]
fn only_the_author_reopens_and_only_a_finished_task() {
    let repo = Repo::new();
    let task = repo.saved();
    let id = task.id.as_str();
    refused(
        stw(&repo.main, "other", &["task", "reopen", id]),
        "was finished by author",
        &repo.main,
    );
    refused(
        stw(&repo.main, "unknown", &["task", "reopen", id]),
        "set STW_ACTOR",
        &repo.main,
    );
    repo.refused(&["task", "reopen", "000000000000000000000"], "no Task");
    let planned = repo.ok(&["task", "create", "planned"]);
    repo.refused(&["task", "reopen", &planned], "has not been started");
    let open = repo.start();
    refused(
        stw(&repo.main, "other", &["task", "reopen", &open.id]),
        "is claimed by author",
        &repo.main,
    );
    let refusal = contract(&text(
        &stw(&repo.main, "other", &["task", "reopen", id, "--json"])
            .output()
            .unwrap()
            .stdout,
    ));
    assert_eq!(refusal["outcome"], "refused");
    assert!(!task.binding().exists());
}

#[test]
fn a_task_on_the_stream_is_not_reopened_and_a_part_of_it_is_named() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    let first = task.head();
    task.record("two");
    task.ok(&["task", "finish"]);
    git(&repo.main, &["merge", "--ff-only", &first]);
    let done = json(&repo.ok(&["task", "reopen", &task.id, "--dry-run", "--json"]));
    let notes = done["notes"].to_string();
    assert!(
        notes.contains("already on the Stream") && notes.contains(&first),
        "{notes}"
    );
    git(&repo.main, &["merge", "--ff-only", &task.head()]);
    repo.refused(&["task", "reopen", &task.id], "already on the Stream");

    // Copies with the same patch are on the Stream too.
    let copied = repo.start();
    copied.record("copied");
    copied.ok(&["task", "finish"]);
    git(&repo.main, &["commit", "--allow-empty", "-m", "elsewhere"]);
    git(&repo.main, &["cherry-pick", &copied.head()]);
    repo.refused(&["task", "reopen", &copied.id], "already on the Stream");
}

#[test]
fn a_stream_that_cannot_be_read_to_the_end_refuses() {
    let repo = Repo::new();
    let task = repo.saved();
    let shallow = repo.main.join(".git/shallow");
    // The Stream moved on, and this clone does not have its history down to the base of the Task.
    git(
        &repo.main,
        &["commit", "--allow-empty", "-m", "one further"],
    );
    git(
        &repo.main,
        &["commit", "--allow-empty", "-m", "and another"],
    );
    std::fs::write(
        &shallow,
        format!("{}\n", git(&repo.main, &["rev-parse", "main~1"])),
    )
    .unwrap();
    repo.refused(&["task", "reopen", &task.id], "cannot be read to the end");
    std::fs::remove_file(shallow).unwrap();
    git(&repo.main, &["switch", "-c", "aside"]);
    git(&repo.main, &["branch", "-D", "main"]);
    repo.refused(
        &["task", "reopen", &task.id],
        "cannot tell whether Records are on the Stream main",
    );
}

#[test]
fn a_missing_or_foreign_checkout_is_refused_with_the_next_step() {
    let repo = Repo::new();
    let task = repo.saved();
    let head = task.head();
    std::fs::write(task.binding(), "someone else").unwrap();
    repo.refused(&["task", "reopen", &task.id], "bound to something else");
    std::fs::remove_file(task.binding()).unwrap();

    std::fs::remove_dir_all(&task.worktree).unwrap();
    let folder = task.worktree.to_str().unwrap().to_owned();
    let command = format!("git worktree add --detach {folder} {head}");
    repo.refused(&["task", "reopen", &task.id], &command);
    // The step that is named works.
    git(&repo.main, &["worktree", "prune"]);
    git(&repo.main, &["worktree", "add", "--detach", &folder, &head]);
    assert!(repo
        .ok(&["task", "reopen", &task.id])
        .starts_with("reopened "));
}

#[test]
fn work_done_with_git_after_the_finish_stays_and_is_taken_over() {
    let repo = Repo::new();
    let task = repo.saved();
    std::fs::write(task.worktree.join("plain"), "plain").unwrap();
    git(&task.worktree, &["add", "plain"]);
    git(&task.worktree, &["commit", "-m", "plain"]);
    std::fs::write(task.worktree.join("loose"), "loose").unwrap();
    let head = task.head();
    let done = json(&repo.ok(&["task", "reopen", &task.id, "--json"]));
    let notes = done["notes"].to_string();
    assert!(notes.contains("not at the finished"), "{notes}");
    assert!(notes.contains("uncommitted changes"), "{notes}");
    assert_eq!(task.head(), head);
    assert_eq!(
        std::fs::read_to_string(task.worktree.join("loose")).unwrap(),
        "loose"
    );
    std::fs::remove_file(task.worktree.join("loose")).unwrap();
    assert_eq!(
        task.ok(&["task", "finish", "--save"]),
        format!("{}/2", task.id)
    );
}

#[test]
fn a_branch_or_a_rebase_in_the_checkout_is_named_and_commit_stays_refused() {
    let repo = Repo::new();
    let task = repo.saved();
    git(&task.worktree, &["switch", "-c", "side"]);
    let done = json(&repo.ok(&["task", "reopen", &task.id, "--json"]));
    assert!(
        done["notes"].to_string().contains("HEAD is on side"),
        "{done}"
    );
    std::fs::write(task.worktree.join("two"), "two").unwrap();
    git(&task.worktree, &["add", "two"]);
    let before = git(&repo.main, &["show-ref"]);
    assert!(!task.out(&["commit", "-m", "two"]).status.success());
    assert_eq!(git(&repo.main, &["show-ref"]), before);

    git(&task.worktree, &["commit", "-m", "two"]);
    git(&task.worktree, &["switch", "--detach"]);
    let stopped = Command::new("git")
        .current_dir(&task.worktree)
        .args(["rebase", "--exec", "false", "HEAD~1"])
        .output()
        .unwrap();
    assert!(!stopped.status.success());
    let done = json(&repo.ok(&["task", "reopen", &task.id, "--json"]));
    assert!(
        done["notes"]
            .to_string()
            .contains("operation is in progress"),
        "{done}"
    );
    std::fs::write(task.worktree.join("three"), "three").unwrap();
    git(&task.worktree, &["add", "three"]);
    let before = git(&repo.main, &["show-ref"]);
    assert!(!task.out(&["commit", "-m", "three"]).status.success());
    assert_eq!(git(&repo.main, &["show-ref"]), before);
}

#[test]
fn a_finished_task_names_reopen_where_a_commit_is_tried() {
    let repo = Repo::new();
    let task = repo.saved();
    std::fs::write(task.worktree.join("two"), "two").unwrap();
    git(&task.worktree, &["add", "two"]);
    for args in [&["commit", "-m", "two"][..], &["amend"][..]] {
        let out = task.out(args);
        assert!(!out.status.success(), "{out:?}");
        let said = text(&out.stderr);
        assert!(
            said.contains(&format!("stw task reopen {}", task.id)),
            "{said}"
        );
    }
}

#[test]
#[cfg(debug_assertions)]
fn a_reopen_killed_before_the_binding_is_completed_by_a_second_one() {
    let repo = Repo::new();
    let task = repo.saved();
    let killed = stw(&repo.main, "author", &["task", "reopen", &task.id])
        .env("STW_UNDO_KILL_AT", "after-task-reopen")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    assert!(!task.binding().exists());
    let again = format!("stw task reopen {} again", task.id);
    assert!(task.ok(&["status"]).contains(&again));
    std::fs::write(task.worktree.join("two"), "two").unwrap();
    git(&task.worktree, &["add", "two"]);
    let out = task.out(&["commit", "-m", "two"]);
    assert!(text(&out.stderr).contains(&again), "{out:?}");
    let state = repo.state();
    assert!(repo
        .ok(&["task", "reopen", &task.id])
        .starts_with("reopened "));
    assert_eq!(repo.state(), state);
    task.ok(&["commit", "-m", "two"]);
}

#[test]
#[cfg(debug_assertions)]
fn a_reopen_does_not_run_while_the_finish_still_writes() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    let gate = repo.temp.path().join("gate");
    std::fs::create_dir(&gate).unwrap();
    let finish = stw(&task.worktree, "author", &["task", "finish"])
        .env("STW_TEST_FINISH_GATE", &gate)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !gate.join(format!("{}.ready", task.id)).exists() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    repo.refused(
        &["task", "reopen", &task.id],
        "another stw command is changing",
    );
    std::fs::write(gate.join("release"), "").unwrap();
    let out = finish.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    repo.ok(&["task", "reopen", &task.id]);
}

#[test]
fn reopens_at_the_same_time_leave_one_open_task() {
    let repo = Repo::new();
    let task = repo.saved();
    let children: Vec<_> = (0..4)
        .map(|_| {
            stw(&repo.main, "author", &["task", "reopen", &task.id])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let results: Vec<_> = children
        .into_iter()
        .map(|child| child.wait_with_output().unwrap())
        .collect();
    let reopened = results
        .iter()
        .filter(|out| text(&out.stdout).starts_with("reopened "))
        .count();
    assert_eq!(reopened, 1, "{results:?}");
    for out in &results {
        assert!(
            out.status.success() || text(&out.stderr).contains("another stw command"),
            "{out:?}"
        );
    }
    task.record("two");
}

#[test]
fn the_watcher_reports_a_reopening_and_not_a_second_start() {
    let repo = Repo::new();
    let task = repo.saved();
    let cursor = repo.temp.path().join("cursor");
    // The exit code says whether a named wait was met (0) or ran out of time (4).
    let watch_in = |cursor: &std::path::Path, args: &[&str]| -> (i32, Vec<serde_json::Value>) {
        let out = stw(
            &repo.main,
            "author",
            &["watch", "--tasks", "--json", "--state-dir"],
        )
        .arg(cursor)
        .args(args)
        .output()
        .unwrap();
        let code = out.status.code().unwrap();
        assert!(code == 0 || code == 4, "{out:?}");
        let events = text(&out.stdout)
            .lines()
            .map(|line| json(line)["data"].clone())
            .collect();
        (code, events)
    };
    let watch = |args: &[&str]| watch_in(&cursor, args);
    watch(&["--once"]);
    repo.ok(&["task", "reopen", &task.id]);
    let kinds: Vec<_> = watch(&["--once"])
        .1
        .iter()
        .map(|event| event["kind"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(kinds, ["task-reopened", "task-holder-changed"]);
    // A named wait for a reopening needs the event; a saved Revision of before still meets its own wait.
    let reopened = format!("task-reopened:{}", task.id);
    let wait = watch(&["--until-event", &reopened, "--timeout", "1s"]);
    assert_eq!(wait, (4, vec![]));
    let saved = format!("task-saved:{}", task.id);
    let wait = watch(&["--until-event", &saved, "--timeout", "1s"]);
    assert_eq!(wait, (0, vec![]));
    // The waits for the next revision and the next finish of this Task, as a reviewer runs them: neither is met by
    // what is there.
    let of_task = repo.temp.path().join("of-task");
    let next_save = ["--task", &task.id, "--until-event", "task-saved"];
    assert_eq!(
        watch_in(&of_task, &[&next_save[..], &["--timeout", "1s"]].concat()).0,
        4
    );
    let next_finish = format!("task-finished:{}", task.id);
    assert_eq!(
        watch(&["--until-event", &next_finish, "--timeout", "1s"]).0,
        4
    );
    task.record("two");
    task.ok(&["task", "finish", "--save"]);
    let (code, events) = watch_in(&of_task, &[&next_save[..], &["--timeout", "5s"]].concat());
    let saved: Vec<_> = (events.iter())
        .filter(|event| event["kind"] == "task-saved")
        .map(|event| event["details"]["revision"].clone())
        .collect();
    assert_eq!((code, saved), (0, vec![serde_json::json!(2)]), "{events:?}");
    assert_eq!(
        watch(&["--until-event", &next_finish, "--timeout", "1s"]).0,
        0
    );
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

#[test]
fn a_landed_or_abandoned_task_is_left_for_a_new_one() {
    for (lifecycle, why) in [
        (Lifecycle::Landed, "has landed"),
        (Lifecycle::Abandoned, "is abandoned"),
    ] {
        let repo = Repo::new();
        let task = repo.saved();
        close(&repo, &task.id, lifecycle);
        repo.refused(&["task", "reopen", &task.id], why);
        repo.refused(&["task", "reopen", &task.id], "stw task create");
    }
}

#[test]
fn a_copy_is_named_as_one_and_can_still_be_amended() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    task.record("two");
    let second = task.head();
    task.ok(&["task", "finish"]);
    git(&repo.main, &["commit", "--allow-empty", "-m", "elsewhere"]);
    git(&repo.main, &["cherry-pick", &second]);
    let done = contract(&repo.ok(&["task", "reopen", &task.id, "--json"]));
    let notes = done["notes"].to_string();
    assert!(
        notes.contains(&format!("on the Stream as copies: {second}")),
        "{notes}"
    );
    assert!(!notes.contains("cannot be amended"), "{notes}");
    task.ok(&["reword", "-m", "two, reworded"]);
}

#[test]
fn the_same_patch_by_another_author_is_no_copy() {
    let repo = Repo::new();
    let task = repo.saved();
    git(&repo.main, &["cherry-pick", "--no-commit", &task.head()]);
    git(&repo.main, &["config", "user.name", "Other"]);
    git(&repo.main, &["commit", "-m", "the same change"]);
    git(&repo.main, &["config", "user.name", "Example"]);
    assert_eq!(repo.overview(&task.id), "finished");
    assert!(repo
        .ok(&["task", "reopen", &task.id])
        .starts_with("reopened "));
}

/// Let main follow `origin/main` without a remote that can be reached, and set that branch to `tip`.
fn upstream(repo: &Repo, tip: &str) {
    for (key, value) in [
        ("remote.origin.url", "/nowhere"),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
        ("branch.main.remote", "origin"),
        ("branch.main.merge", "refs/heads/main"),
    ] {
        git(&repo.main, &["config", key, value]);
    }
    git(&repo.main, &["update-ref", "refs/remotes/origin/main", tip]);
}

#[test]
fn a_record_that_the_upstream_holds_is_on_the_stream() {
    let repo = Repo::new();
    let task = repo.saved();
    upstream(&repo, &task.head());
    repo.refused(&["task", "reopen", &task.id], "already on the Stream");
    git(
        &repo.main,
        &["update-ref", "-d", "refs/remotes/origin/main"],
    );
    repo.refused(&["task", "reopen", &task.id], "upstream branch is not here");
}

#[test]
fn a_copy_that_only_the_upstream_holds_counts_as_for_the_list() {
    let repo = Repo::new();
    let task = repo.saved();
    git(&repo.main, &["switch", "-c", "aside"]);
    git(&repo.main, &["commit", "--allow-empty", "-m", "elsewhere"]);
    git(&repo.main, &["cherry-pick", &task.head()]);
    let copy = git(&repo.main, &["rev-parse", "HEAD"]);
    git(&repo.main, &["switch", "main"]);
    upstream(&repo, &copy);
    assert_eq!(repo.overview(&task.id), "finished");
    assert!(repo
        .ok(&["task", "reopen", &task.id])
        .starts_with("reopened "));
}

#[test]
#[cfg(debug_assertions)]
fn a_finish_killed_after_its_publication_is_cleared_by_the_reopen() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    let killed = stw(&task.worktree, "author", &["task", "finish"])
        .env("STW_UNDO_KILL_AT", "after-task-finish")
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    assert!(repo
        .ok(&["task", "reopen", &task.id])
        .starts_with("reopened "));
    task.record("two");
    task.ok(&["task", "finish"]);
}

#[test]
#[cfg(debug_assertions)]
fn a_save_holds_the_task_until_it_is_done() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    task.ok(&["task", "finish"]);
    let gate = repo.temp.path().join("gate");
    std::fs::create_dir(&gate).unwrap();
    let save = stw(&repo.main, "author", &["task", "save", &task.id])
        .env("STW_TEST_SAVE_GATE", &gate)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !gate.join(format!("{}.ready", task.id)).exists() {
        assert!(std::time::Instant::now() < until);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    repo.refused(
        &["task", "reopen", &task.id],
        "another stw command is changing",
    );
    std::fs::write(gate.join("release"), "").unwrap();
    let out = save.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    repo.ok(&["task", "reopen", &task.id]);
    task.record("two");
}

#[test]
fn the_named_checkout_folder_is_the_one_of_a_start_in_a_submodule_too() {
    let outer = Repo::new();
    let source = outer.temp.path().join("source");
    std::fs::create_dir(&source).unwrap();
    git(&source, &["init", "-b", "main"]);
    git(&source, &["config", "user.name", "Example"]);
    git(&source, &["config", "user.email", "example@example.test"]);
    git(&source, &["commit", "--allow-empty", "-m", "first"]);
    git(
        &outer.main,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            source.to_str().unwrap(),
            "sub",
        ],
    );
    let sub = outer.main.join("sub");
    git(&sub, &["config", "user.name", "Example"]);
    git(&sub, &["config", "user.email", "example@example.test"]);
    let inner = Repo {
        main: sub.clone(),
        temp: tempfile::tempdir().unwrap(),
    };
    inner.ok(&["init"]);
    let task = inner.saved();
    let head = task.head();
    std::fs::remove_dir_all(&task.worktree).unwrap();
    let before = (
        git(&sub, &["status", "--porcelain"]),
        git(&outer.main, &["status", "--porcelain"]),
    );
    let folder = task.worktree.to_str().unwrap();
    inner.refused(
        &["task", "reopen", &task.id],
        &format!("git worktree add --detach {folder} {head}"),
    );
    git(&sub, &["worktree", "prune"]);
    git(&sub, &["worktree", "add", "--detach", folder, &head]);
    assert!(inner
        .ok(&["task", "reopen", &task.id])
        .starts_with("reopened "));
    let after = (
        git(&sub, &["status", "--porcelain"]),
        git(&outer.main, &["status", "--porcelain"]),
    );
    assert_eq!(before, after);
}

#[test]
fn a_configured_folder_inside_the_checkout_is_named_as_a_start_uses_it() {
    let repo = Repo::new();
    let parent = repo.main.join("wt");
    let stw = |args: &[&str]| {
        let mut command = stw(&repo.main, "author", args);
        command.env("STW_TASK_WORKTREES", &parent);
        command
    };
    let run = |args: &[&str]| {
        let out = stw(args).output().unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        text(&out.stdout)
    };
    let id = run(&["task", "create", "configured"]);
    let started = json(&run(&["task", "start", &id, "--json"]));
    let worktree = PathBuf::from(started["worktree"].as_str().unwrap());
    let task = Task { id, worktree };
    task.record("one");
    task.ok(&["task", "finish"]);
    let head = task.head();
    std::fs::remove_dir_all(&task.worktree).unwrap();
    let before = git(&repo.main, &["status", "--porcelain"]);
    let folder = task.worktree.to_str().unwrap();
    refused(
        stw(&["task", "reopen", &task.id]),
        &format!("git worktree add --detach {folder} {head}"),
        &repo.main,
    );
    git(&repo.main, &["worktree", "prune"]);
    git(&repo.main, &["worktree", "add", "--detach", folder, &head]);
    assert!(run(&["task", "reopen", &task.id]).starts_with("reopened "));
    assert_eq!(git(&repo.main, &["status", "--porcelain"]), before);
}
