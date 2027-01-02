#[path = "common/isolate.rs"]
mod isolate;
use std::path::PathBuf;
use std::process::{Command, Output};
use stw::task_storage::{Document, Entry, Lifecycle};

/// A registered repository and one Task, in temporary directories only. `author` starts it, `second` is someone else.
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

/// A result of `task abandon --json`, checked against its contract.
fn contract(out: &str) -> serde_json::Value {
    let schema = json(include_str!("../schema/cli/1/task-abandon.json"));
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

fn shown(repo: &Repo, id: &str) -> serde_json::Value {
    json(&repo.ok(&["task", "show", id, "--json"]))["task"].clone()
}

#[test]
fn an_abandoned_running_task_keeps_its_work_and_is_taken_up_again() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    std::fs::write(task.worktree.join("draft"), "unsaved").unwrap();
    let head = task.head();
    refused(
        stw(&repo.main, "second", &["task", "abandon", &task.id]),
        "held by author",
        &repo.main,
    );
    let done = contract(&repo.ok(&[
        "task",
        "abandon",
        &task.id,
        "--reason",
        "another way",
        "--json",
    ]));
    assert_eq!(
        (&done["outcome"], &done["was"]),
        (&"abandoned".into(), &"running".into())
    );
    assert!(done["notes"].to_string().contains("uncommitted"), "{done}");
    assert_eq!(repo.overview(&task.id), "abandoned");
    assert_eq!(
        shown(&repo, &task.id)["contributors"],
        serde_json::json!(["author"])
    );
    assert_eq!(
        shown(&repo, &task.id)["abandoned"],
        serde_json::json!({"by":"author","reason":"another way"})
    );
    assert!(repo
        .ok(&["task", "show", &task.id])
        .contains("\nAbandoned: by author: another way\n"));
    assert_eq!(
        std::fs::read_to_string(task.worktree.join("draft")).unwrap(),
        "unsaved"
    );
    let hint = format!("stw task reopen {}", task.id);
    for args in [&["commit", "-m", "two"][..], &["task", "finish"][..]] {
        refused(stw(&task.worktree, "author", args), &hint, &repo.main);
    }
    repo.refused(&["task", "start", &task.id], &hint);
    repo.refused(&["task", "take", &task.id], "is abandoned");
    refused(
        stw(&repo.main, "second", &["task", "reopen", &task.id]),
        "abandoned by author",
        &repo.main,
    );
    let state = repo.state();
    assert!(repo
        .ok(&["task", "abandon", &task.id])
        .starts_with("already abandoned "));
    assert_eq!(repo.state(), state);

    assert!(repo
        .ok(&["task", "reopen", &task.id])
        .starts_with("reopened "));
    assert_eq!(repo.overview(&task.id), "in-work");
    assert!(shown(&repo, &task.id)["abandoned"].is_null());
    assert_eq!(task.head(), head);
    task.ok(&["add", "draft"]);
    task.ok(&["commit", "-m", "two"]);
    task.ok(&["task", "finish"]);
}

#[test]
fn the_records_of_an_abandoned_task_survive_without_its_checkout() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    let own = task.head();
    // A commit of plain Git that no command has taken into the Task yet.
    std::fs::write(task.worktree.join("plain"), "plain").unwrap();
    git(&task.worktree, &["add", "plain"]);
    git(&task.worktree, &["commit", "-m", "plain"]);
    let plain = task.head();
    repo.ok(&["task", "abandon", &task.id]);
    std::fs::remove_dir_all(&task.worktree).unwrap();
    git(&repo.main, &["worktree", "prune"]);
    git(&repo.main, &["reflog", "expire", "--expire=now", "--all"]);
    git(&repo.main, &["gc", "--prune=now", "--quiet"]);
    for record in [own, plain] {
        git(&repo.main, &["cat-file", "-e", &record]);
    }
}

#[test]
fn an_abandoned_finished_task_keeps_its_revisions_and_only_the_holder_ends_it() {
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
    refused(
        stw(&repo.main, "second", &["task", "abandon", &task.id]),
        "stw task take",
        &repo.main,
    );
    let done = contract(&repo.ok(&["task", "abandon", &task.id, "--json"]));
    assert_eq!(
        (&done["was"], &done["head"]),
        (&"finished".into(), &head.as_str().into())
    );
    assert_eq!(revisions(), saved);
    assert_eq!(done["worktree"], task.worktree.to_str().unwrap());
    repo.refused(&["task", "save", &task.id], "stw task reopen");
    repo.ok(&["task", "reopen", &task.id]);
    assert_eq!(repo.overview(&task.id), "in-work");
    task.record("two");
    assert_eq!(
        task.ok(&["task", "finish", "--save"]),
        format!("{}/2", task.id)
    );

    // After a take it is the new holder who may, and not the author of the finish.
    second(&repo.main, &["task", "take", &task.id]);
    repo.refused(&["task", "abandon", &task.id], "held by second");
    second(&repo.main, &["task", "abandon", &task.id]);
    repo.refused(&["task", "reopen", &task.id], "abandoned by second");
    second(&repo.main, &["task", "reopen", &task.id]);
    git(&repo.main, &["merge", "--ff-only", &task.head()]);
    second(&repo.main, &["task", "abandon", &task.id]);
    refused(
        stw(&repo.main, "second", &["task", "reopen", &task.id]),
        &format!("every Record of Task {} is already on the Stream", task.id),
        &repo.main,
    );
}

#[test]
fn a_planned_task_is_abandoned_and_planned_again() {
    let repo = Repo::new();
    let id = repo.ok(&["task", "create", "planned"]);
    let done = contract(&repo.ok(&["task", "abandon", &id, "--json"]));
    assert_eq!(done["was"], "planned");
    repo.refused(&["task", "start", &id], "stw task reopen");
    assert!(repo.ok(&["task", "reopen", &id]).starts_with("reopened "));
    assert_eq!(repo.overview(&id), "planned");
    repo.ok(&["task", "start", &id]);
}

#[test]
fn a_landed_task_and_a_call_without_a_name_or_reason_are_refused() {
    let repo = Repo::new();
    let task = repo.saved();
    refused(
        stw(&repo.main, "unknown", &["task", "abandon", &task.id]),
        "STW_ACTOR",
        &repo.main,
    );
    repo.refused(&["task", "abandon", &task.id, "--reason", " "], "reason");
    close(&repo, &task.id, Lifecycle::Landed);
    repo.refused(&["task", "abandon", &task.id], "has landed");
}

#[test]
fn the_watcher_tells_that_a_task_was_abandoned_and_taken_up_again() {
    let repo = Repo::new();
    let task = repo.start();
    let cursor = repo.temp.path().join("cursor");
    let kinds = || -> Vec<String> {
        let out = stw(
            &repo.main,
            "author",
            &[
                "watch",
                "--tasks",
                "--for",
                "author",
                "--json",
                "--state-dir",
            ],
        )
        .arg(&cursor)
        .arg("--once")
        .output()
        .unwrap();
        assert!(out.status.success(), "{out:?}");
        text(&out.stdout)
            .lines()
            .map(|line| json(line)["data"]["kind"].as_str().unwrap().to_owned())
            .collect()
    };
    kinds();
    repo.ok(&["task", "abandon", &task.id]);
    assert_eq!(kinds(), ["task-abandoned", "task-holder-changed"]);
    // A fresh cursor must select the Task by the abandonment after its claim is gone.
    let selected = stw(
        &repo.main,
        "author",
        &[
            "watch",
            "--tasks",
            "--for",
            "author",
            "--until-event",
            &format!("task-created:{}", task.id),
            "--timeout",
            "1s",
            "--state-dir",
        ],
    )
    .arg(repo.temp.path().join("after-abandon"))
    .output()
    .unwrap();
    assert!(selected.status.success(), "{selected:?}");
    repo.ok(&["task", "reopen", &task.id]);
    assert_eq!(kinds(), ["task-reopened", "task-holder-changed"]);
}

#[test]
fn a_running_abandonment_reopen_completes_an_interrupted_binding() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    let head = task.head();
    git(
        &repo.main,
        &["worktree", "remove", task.worktree.to_str().unwrap()],
    );
    let abandoned = contract(&repo.ok(&["task", "abandon", &task.id, "--json"]));
    assert!(
        abandoned["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note
                == "its checkout is not in this clone; what was not committed stays there"),
        "{abandoned}"
    );
    git(
        &repo.main,
        &[
            "worktree",
            "add",
            "--detach",
            task.worktree.to_str().unwrap(),
            &head,
        ],
    );
    let admin = PathBuf::from(git(&task.worktree, &["rev-parse", "--absolute-git-dir"]));
    let killed = stw(&repo.main, "author", &["task", "reopen", &task.id])
        .env("STW_UNDO_KILL_AT", "after-task-reopen")
        .output()
        .unwrap();
    assert!(!killed.status.success(), "{killed:?}");
    assert!(!admin.join("stw-task-binding").exists());
    let before = repo.state();
    repo.ok(&["task", "reopen", &task.id, "--dry-run"]);
    assert_eq!(repo.state(), before);
    assert!(!admin.join("stw-task-binding").exists());
    repo.ok(&["task", "reopen", &task.id]);
    assert!(
        admin.join("stw-task-binding").is_file(),
        "reopen must complete its binding"
    );
    task.record("two");
}

#[test]
fn abandonment_names_the_plain_git_head_after_its_checkout_is_removed() {
    let repo = Repo::new();
    let task = repo.start();
    task.record("one");
    let record = task.head();
    std::fs::write(task.worktree.join("plain"), "plain work").unwrap();
    git(&task.worktree, &["add", "plain"]);
    git(&task.worktree, &["commit", "-m", "plain"]);
    let plain = task.head();
    let done = contract(&repo.ok(&["task", "abandon", &task.id, "--json"]));
    assert_eq!(
        done["head"], plain,
        "abandon must name the kept checkout HEAD"
    );
    git(
        &repo.main,
        &["worktree", "remove", task.worktree.to_str().unwrap()],
    );
    assert_eq!(shown(&repo, &task.id)["head"], plain);
    repo.refused(
        &["task", "reopen", &task.id],
        &format!(
            "git worktree add --detach {} {record}",
            task.worktree.display()
        ),
    );
    repo.refused(
        &["task", "reopen", &task.id],
        &format!("after reopening, bring the kept plain Git commits with git cherry-pick {record}..{plain}"),
    );
    git(&repo.main, &["worktree", "prune"]);
    git(
        &repo.main,
        &[
            "worktree",
            "add",
            "--detach",
            task.worktree.to_str().unwrap(),
            &record,
        ],
    );
    repo.ok(&["task", "reopen", &task.id]);
    assert_eq!(task.head(), record);
    git(
        &task.worktree,
        &["cherry-pick", &format!("{record}..{plain}")],
    );
    task.record("after-reopening");
    assert_eq!(
        std::fs::read_to_string(task.worktree.join("plain")).unwrap(),
        "plain work"
    );
    assert_eq!(
        task.ok(&["task", "finish", "--save"]),
        format!("{}/1", task.id)
    );
}

#[test]
fn any_named_caller_can_replan_a_task_abandoned_before_starting() {
    let repo = Repo::new();
    let id = repo.ok(&["task", "create", "planned"]);
    second(&repo.main, &["task", "abandon", &id]);
    refused(
        stw(&repo.main, "unknown", &["task", "reopen", &id]),
        "STW_ACTOR",
        &repo.main,
    );
    repo.ok(&["task", "reopen", &id, "--dry-run"]);
    repo.ok(&["task", "reopen", &id]);
    assert_eq!(repo.overview(&id), "planned");
}

#[test]
fn a_foreign_reopen_and_take_name_the_holder_and_the_way_to_new_work() {
    let repo = Repo::new();
    let task = repo.saved();
    second(&repo.main, &["task", "take", &task.id]);
    second(&repo.main, &["task", "abandon", &task.id]);
    for (command, hints) in [
        (
            "reopen",
            vec!["only second can", "stw task create", "stw record copy"],
        ),
        ("take", vec!["stw task create", "stw record copy"]),
    ] {
        for hint in hints {
            repo.refused(&["task", command, &task.id], hint);
        }
    }
}

#[test]
fn an_abandoned_checkout_is_named_in_show_and_in_its_local_status() {
    let repo = Repo::new();
    let task = repo.start();
    std::fs::write(task.worktree.join("draft"), "only here").unwrap();
    repo.ok(&["task", "abandon", &task.id]);
    assert_eq!(
        shown(&repo, &task.id)["worktree"],
        task.worktree.to_str().unwrap()
    );
    let status = task.ok(&["status"]);
    assert!(
        status.contains(&task.id) && status.contains("abandoned"),
        "{status}"
    );
    assert!(
        status.contains(&format!("stw task reopen {}", task.id)),
        "{status}"
    );
    let status = json(&task.ok(&["status", "--json"]));
    assert_eq!(status["data"]["task"]["id"], task.id);
    assert_eq!(status["data"]["task"]["state"], "abandoned");
    assert!(
        status["next"][0]["command"]
            .as_str()
            .is_some_and(|s| s.contains("task reopen")),
        "{status}"
    );
}

#[test]
fn repeating_abandon_with_a_reason_says_that_the_earlier_reason_stays() {
    let repo = Repo::new();
    let task = repo.start();
    repo.ok(&["task", "abandon", &task.id, "--reason", "first"]);
    let before = repo.state();
    let output = repo.out(&["task", "abandon", &task.id, "--reason", "second"]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        text(&output.stderr).contains("earlier reason stays"),
        "{output:?}"
    );
    let done = contract(&repo.ok(&["task", "abandon", &task.id, "--reason", "second", "--json"]));
    assert!(
        done["notes"].to_string().contains("earlier reason stays"),
        "{done}"
    );
    assert_eq!(shown(&repo, &task.id)["abandoned"]["reason"], "first");
    assert_eq!(repo.state(), before);
}
