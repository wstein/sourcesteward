#[path = "common/isolate.rs"]
mod isolate;

use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const STATE: &str = "refs/stw/v2/state";
const CODE: &str = "projects/code";

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).trim().into()
}

fn configure(dir: &Path) {
    git(dir, &["config", "user.name", "Example"]);
    git(dir, &["config", "user.email", "example@example.test"]);
    git(dir, &["config", "commit.gpgsign", "false"]);
    git(dir, &["config", "maintenance.auto", "false"]);
}

fn repository(dir: &Path) {
    std::fs::create_dir(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    configure(dir);
    git(dir, &["commit", "-q", "--allow-empty", "-m", "initial"]);
}

/// A registered workspace with a registered submodule.
struct Workspace(tempfile::TempDir);
impl Workspace {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let found = Self(temp);
        repository(&found.path("origin"));
        repository(&found.path("ws"));
        git(
            &found.path("ws"),
            &["submodule", "--quiet", "add", "../origin", CODE],
        );
        git(&found.path("ws"), &["commit", "-qm", "add code"]);
        configure(&found.code());
        found.run(&found.path("ws"), &["init"]);
        found.run(&found.code(), &["init"]);
        found
    }
    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
    fn code(&self) -> PathBuf {
        self.path("ws").join(CODE)
    }
    fn call(&self, dir: &Path, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(dir)
            .env("STW_ACTOR", "author")
            .env("STW_TASK_WORKTREES", self.path("worktrees"))
            .env_remove("STW_AGENT")
            .env_remove("STW_ROOT")
            .args(args)
            .output()
            .unwrap()
    }
    fn run(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.call(dir, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim_end().into()
    }
    fn refused(&self, dir: &Path, args: &[&str], why: &str) {
        let state = || git(dir, &["for-each-ref", STATE]);
        let before = state();
        let output = self.call(dir, args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(said.contains(why), "{args:?}: {said}");
        assert_eq!(state(), before, "{args:?}");
    }
    fn json(&self, dir: &Path, args: &[&str]) -> Value {
        let output = self.call(dir, &[args, &["--json"]].concat());
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        let schema = match value["command"].as_str().unwrap() {
            command if command.starts_with("wi ") => include_str!("../schema/cli/1/wi.json"),
            "task show" => include_str!("../schema/cli/1/task-show.json"),
            "task create" => return value,
            _ => include_str!("../schema/cli/1/task-link.json"),
        };
        let schema: Value = serde_json::from_str(schema).unwrap();
        let schema = jsonschema::validator_for(&schema).unwrap();
        let errors: Vec<_> = schema.iter_errors(&value).map(|e| e.to_string()).collect();
        assert!(errors.is_empty(), "{value}: {errors:?}");
        value
    }
    /// A workspace item, and the code repository pointing at the workspace.
    fn shared() -> Self {
        let found = Self::new();
        found.run(
            &found.path("ws"),
            &[
                "wi",
                "create",
                "secret-title",
                "--description",
                "## Why\nsecret-text\n",
            ],
        );
        found.run(&found.code(), &["wi", "source", "set", "../.."]);
        found
    }
}

#[test]
fn a_submodule_uses_the_items_of_the_workspace_and_stores_no_text() {
    let ws = Workspace::shared();
    let (root, code) = (ws.path("ws"), ws.code());
    let source = ws.json(&code, &["wi", "source"]);
    assert_eq!(source["source"]["path"], "../..");
    assert_eq!(source["source"]["unknown"], Value::Null);
    assert_eq!(ws.run(&code, &["wi", "create", "From code"]), "WI-0002");
    assert!(ws.run(&root, &["wi", "list"]).contains("From code"));

    let started = ws.json(
        &code,
        &["task", "create", "Work", "--start", "--wi", "WI-0001"],
    );
    let (id, worktree) = (
        started["id"].as_str().unwrap(),
        PathBuf::from(started["worktree"].as_str().unwrap()),
    );
    // The path is taken from the main checkout, also in the checkout of the Task.
    let shown = ws.json(&worktree, &["task", "show", id]);
    assert_eq!(shown["task"]["work_items"][0]["title"], "secret-title");
    assert_eq!(shown["task"]["work_items"][0]["read_version"], 1);
    ws.run(
        &root,
        &["wi", "set", "WI-0001", "--title", "secret-renamed"],
    );
    assert_eq!(
        ws.json(&code, &["task", "show", id])["task"]["work_items"][0]["changed"],
        true
    );
    let item = ws.json(&code, &["wi", "show", "WI-0001"]);
    assert_eq!(
        item["work_item"]["tasks"],
        json!([{"id":id, "state":"active", "title":"Work"}])
    );
    // The code repository has IDs and numbers only, in every object it ever wrote.
    let objects = git(&code, &["cat-file", "--batch-all-objects", "--batch"]);
    assert!(objects.contains("Work") && !objects.contains("secret"));
    // Moved as a whole, as under another mount, the relative path still holds.
    std::fs::rename(&root, ws.path("moved")).unwrap();
    let moved = ws.path("moved").join(CODE);
    assert!(ws.run(&moved, &["wi", "list"]).contains("secret-renamed"));
}

#[test]
fn a_place_is_entered_only_where_each_number_stays_one() {
    let ws = Workspace::new();
    let (root, code) = (ws.path("ws"), ws.code());
    let set = |path: &'static str| ["wi", "source", "set", path];
    assert_eq!(ws.run(&code, &["wi", "source"]), "this repository");
    ws.refused(&code, &set("."), "this repository itself");
    ws.refused(&code, &set("../nothing"), "there is no repository");
    ws.refused(&code, &set("../../../origin"), "not registered");
    git(&root, &["worktree", "add", "-q", "--detach", "../linked"]);
    ws.refused(&code, &set("../../../linked"), "linked worktree");
    // Resolved, as the current directory is, where the temporary folder is a symbolic link.
    let absolute = root.canonicalize().unwrap();
    ws.run(&code, &["wi", "source", "set", absolute.to_str().unwrap()]);
    assert_eq!(ws.json(&code, &["wi", "source"])["source"]["path"], "../..");
    let again = ws.json(&code, &set("../.."));
    assert_eq!(again["outcome"], "unchanged");
    ws.refused(&root, &set("projects/code"), "name the place itself");

    let own = Workspace::new();
    own.run(&own.code(), &["wi", "create", "Own"]);
    own.refused(&own.code(), &set("../.."), "work items of its own");
}

#[test]
fn an_unreadable_place_leaves_ids_and_refuses_only_new_links() {
    let ws = Workspace::shared();
    let (root, code) = (ws.path("ws"), ws.code());
    let id = ws.run(&code, &["task", "create", "Work", "--wi", "WI-0001"]);
    let tip = git(&root, &["rev-parse", STATE]);
    git(&root, &["update-ref", "-d", STATE]);

    let source = ws.json(&code, &["wi", "source"]);
    assert!(source["source"]["unknown"]
        .as_str()
        .unwrap()
        .contains("cannot be read"));
    let shown = ws.json(&code, &["task", "show", &id]);
    let item = &shown["task"]["work_items"][0];
    assert_eq!(item["title"], Value::Null);
    let item = item["id"].as_str().unwrap();
    assert!(ws.run(&code, &["task", "show", &id]).contains("unknown"));
    ws.refused(
        &code,
        &["task", "link", "add", &id, "--wi", "WI-0001"],
        "work items are kept in ../..",
    );
    ws.refused(&code, &["wi", "list"], "cannot be read");
    let output = ws.call(&code, &["task", "start", &id]);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be read"));
    ws.run(&code, &["status"]);
    let removed = ws.json(&code, &["task", "link", "remove", &id, "--wi", item]);
    assert_eq!(removed["outcome"], "unlinked");

    // Another repository at the path is not taken for the place.
    ws.run(&root, &["init"]);
    assert_ne!(git(&root, &["rev-parse", STATE]), tip);
    ws.refused(&code, &["wi", "list"], "another repository is there");
}

#[test]
fn a_place_can_change_only_after_its_last_task_link_is_removed() {
    for started in [false, true] {
        let ws = Workspace::shared();
        let code = ws.code();
        repository(&ws.path("other"));
        ws.run(&ws.path("other"), &["init"]);
        let id = ws.run(&code, &["task", "create", "Work", "--wi", "WI-1"]);
        if started {
            ws.run(&code, &["task", "start", &id]);
        }
        let second = ws.run(&code, &["task", "create", "Other work", "--wi", "WI-1"]);
        ws.refused(
            &code,
            &["wi", "source", "set", "../../../other"],
            "Tasks link work items",
        );
        ws.run(&code, &["task", "link", "remove", &id, "--wi", "WI-1"]);
        ws.refused(
            &code,
            &["wi", "source", "set", "../../../other"],
            "Tasks link work items",
        );
        ws.run(&code, &["task", "link", "remove", &second, "--wi", "WI-1"]);
        ws.run(&code, &["wi", "source", "set", "../../../other"]);
        assert_eq!(
            ws.json(&code, &["wi", "source"])["source"]["path"],
            "../../../other"
        );
    }
}

/// Replace one private metadata file, keeping every other entry and its history.
fn source_entry(dir: &Path, text: &str) {
    let scratch = tempfile::tempdir().unwrap();
    let entry = scratch.path().join("source.json");
    std::fs::write(&entry, text).unwrap();
    let blob = git(dir, &["hash-object", "-w", entry.to_str().unwrap()]);
    let tip = git(dir, &["rev-parse", STATE]);
    let index = scratch.path().join("index");
    let with_index = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(dir)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    with_index(&["read-tree", &tip]);
    with_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},work-item-source.json"),
    ]);
    let tree = with_index(&["write-tree"]);
    let commit = git(
        dir,
        &["commit-tree", &tree, "-p", &tip, "-m", "replace source"],
    );
    git(dir, &["update-ref", STATE, &commit, &tip]);
}

#[test]
fn a_newer_source_format_keeps_linked_tasks_working() {
    let ws = Workspace::shared();
    let code = ws.code();
    let id = ws.run(&code, &["task", "create", "Work", "--wi", "WI-1"]);
    source_entry(&code, r#"{"schema_version":2,"place":"elsewhere"}"#);
    ws.refused(&code, &["wi", "list"], "newer format");
    ws.refused(
        &code,
        &["task", "link", "add", &id, "--wi", "WI-1"],
        "newer format",
    );
    let linked = ws.json(&code, &["task", "links", &id]);
    assert_eq!(linked["work_items"][0]["title"], Value::Null);
    let output = ws.call(&code, &["task", "start", &id]);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("newer format"));
    assert_eq!(
        ws.json(&code, &["task", "show", &id])["task"]["work_items"][0]["title"],
        Value::Null
    );
    ws.run(&code, &["status"]);
}

#[cfg(unix)]
#[test]
fn a_place_entered_through_an_alias_still_works_after_a_move() {
    let ws = Workspace::new();
    let root = ws.path("ws");
    ws.run(&root, &["wi", "create", "Shared"]);
    let alias = ws.path("alias");
    std::os::unix::fs::symlink(&root, &alias).unwrap();
    ws.run(
        &ws.code(),
        &["wi", "source", "set", alias.to_str().unwrap()],
    );
    assert_eq!(
        ws.json(&ws.code(), &["wi", "source"])["source"]["path"],
        "../.."
    );
    std::fs::rename(&root, ws.path("moved")).unwrap();
    assert!(ws
        .run(&ws.path("moved").join(CODE), &["wi", "list"])
        .contains("Shared"));
}

#[test]
fn a_wrong_place_can_be_corrected_when_links_name_the_real_place() {
    let ws = Workspace::shared();
    let code = ws.code();
    let original = ws.json(&code, &["wi", "source"])["source"].clone();
    let id = ws.run(
        &code,
        &[
            "task", "create", "Work", "--start", "--wi", "WI-1", "--json",
        ],
    );
    assert!(id.contains("worktree"));
    repository(&ws.path("other"));
    ws.run(&ws.path("other"), &["init"]);
    // Reproduce an entry written by a build that did not check planned links.
    let spare = Workspace::new();
    spare.run(
        &spare.code(),
        &["wi", "source", "set", ws.path("other").to_str().unwrap()],
    );
    let other = spare.json(&spare.code(), &["wi", "source"])["source"]["repository"].clone();
    source_entry(
        &code,
        &json!({"schema_version":1,"repository":other,"path":"../../../other"}).to_string(),
    );
    ws.run(&code, &["wi", "source", "set", "../.."]);
    assert_eq!(ws.json(&code, &["wi", "source"])["source"], original);
}

#[test]
fn a_source_switch_during_task_creation_keeps_every_successful_link_readable() {
    let ws = Workspace::shared();
    let code = ws.code();
    repository(&ws.path("other"));
    ws.run(&ws.path("other"), &["init"]);
    ws.run(&ws.path("other"), &["wi", "create", "Other title"]);
    for _ in 0..60 {
        let barrier = std::sync::Barrier::new(2);
        let (created, _) = std::thread::scope(|scope| {
            let create = scope.spawn(|| {
                barrier.wait();
                ws.call(&code, &["task", "create", "Work", "--wi", "WI-1"])
            });
            let switch = scope.spawn(|| {
                barrier.wait();
                ws.call(&code, &["wi", "source", "set", "../../../other"])
            });
            (create.join().unwrap(), switch.join().unwrap())
        });
        assert!(created.status.success(), "{created:?}");
        let id = String::from_utf8(created.stdout).unwrap().trim().to_owned();
        let shown = ws.json(&code, &["task", "links", &id]);
        let linked = &shown["work_items"][0];
        assert!(
            linked["title"].is_string(),
            "a successful create must link the current place: {shown}"
        );
        ws.run(
            &code,
            &[
                "task",
                "link",
                "remove",
                &id,
                "--wi",
                linked["id"].as_str().unwrap(),
            ],
        );
        ws.run(&code, &["wi", "source", "set", "../.."]);
    }
}

#[test]
fn removing_a_link_when_the_place_is_missing_names_and_uses_the_item_id() {
    let ws = Workspace::new();
    let root = ws.path("ws");
    let code = ws.path("standalone");
    repository(&code);
    ws.run(&code, &["init"]);
    ws.run(&root, &["wi", "create", "Keep this item"]);
    ws.run(&code, &["wi", "source", "set", "../ws"]);
    let task = ws.run(&code, &["task", "create", "Work", "--wi", "WI-1"]);
    let item = ws.json(&code, &["task", "links", &task])["work_items"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    std::fs::rename(root.join(".git"), root.join(".git-unavailable")).unwrap();
    let before = git(&code, &["for-each-ref", STATE]);
    let refused = ws.call(&code, &["task", "link", "remove", &task, "--wi", "WI-1"]);
    assert!(!refused.status.success(), "{refused:?}");
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains(&format!("stw task links {task}")), "{said}");
    assert!(
        said.contains(&format!("stw task link remove {task} --wi ITEM_ID")),
        "{said}"
    );
    assert_eq!(git(&code, &["for-each-ref", STATE]), before);
    let shown = ws.json(&code, &["task", "links", &task]);
    assert_eq!(shown["work_items"][0]["id"], item);
    let removed = ws.json(&code, &["task", "link", "remove", &task, "--wi", &item]);
    assert_eq!(removed["outcome"], "unlinked");
    assert_eq!(
        ws.json(&code, &["task", "links", &task])["work_items"],
        json!([])
    );
}
