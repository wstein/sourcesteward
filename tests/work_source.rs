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
