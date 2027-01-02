#[path = "common/isolate.rs"]
mod isolate;

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Repo(tempfile::TempDir, PathBuf);
impl Repo {
    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(&self.1)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().into()
    }
    fn call(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&self.1)
            .env("STW_ACTOR", "starter")
            .env("STW_TASK_WORKTREES", self.0.path().join("worktrees"))
            .env_remove("STW_ROOT")
            .args(args)
            .output()
            .unwrap()
    }
    fn run(&self, args: &[&str]) -> String {
        let output = self.call(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().into()
    }
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        let repo = Self(temp, root);
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Example"]);
        repo.git(&["config", "user.email", "example@example.test"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo.git(&["config", "maintenance.auto", "false"]);
        repo.git(&["commit", "-q", "--allow-empty", "-m", "initial"]);
        repo.run(&["init"]);
        repo
    }
}

/// Snapshot every regular file and symlink in the isolated checkout and Git directory.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, path: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() {
                walk(root, &path, out);
            } else {
                let bytes = if metadata.file_type().is_symlink() {
                    std::fs::read_link(&path)
                        .unwrap()
                        .as_os_str()
                        .as_encoded_bytes()
                        .to_vec()
                } else {
                    std::fs::read(&path).unwrap()
                };
                out.insert(path.strip_prefix(root).unwrap().to_owned(), bytes);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn list_and_show_are_read_only_in_text_and_json() {
    let repo = Repo::new();
    let planned = repo.run(&["task", "create", "planned"]);
    let started: Value =
        serde_json::from_str(&repo.run(&["task", "create", "active", "--start", "--json"]))
            .unwrap();
    let id = started["id"].as_str().unwrap();
    let tree = Path::new(started["worktree"].as_str().unwrap());
    std::fs::write(tree.join("untracked"), b"own work\n").unwrap();
    let before = snapshot(repo.0.path());
    let list_text = repo.run(&["task", "list"]);
    assert!(
        list_text.contains(&planned) && list_text.contains(id) && list_text.contains("planned")
    );
    let list: Value = serde_json::from_str(&repo.run(&["task", "list", "--json"])).unwrap();
    assert_eq!(
        (list["schema_version"].as_u64(), list["command"].as_str()),
        (Some(1), Some("task list"))
    );
    assert_eq!(list["writes"], serde_json::json!([]));
    let schema: Value =
        serde_json::from_str(include_str!("../schema/cli/1/task-list.json")).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&list), "{:?}", validator.validate(&list));
    let mut invalid = list.clone();
    invalid["writes"] = serde_json::json!(["ref"]);
    assert!(!validator.is_valid(&invalid));
    let rows = list["tasks"].as_array().unwrap();
    let planned_row = rows.iter().find(|row| row["id"] == planned).unwrap();
    assert_eq!(planned_row["state"], "planned");
    assert_eq!(planned_row["records"], serde_json::json!([]));
    assert!(rows.iter().any(|row| row["id"] == id));
    let show: Value =
        serde_json::from_str(&repo.run(&["task", "show", &id[..8], "--json"])).unwrap();
    assert_eq!(show["command"], "task show");
    assert_eq!(show["writes"], serde_json::json!([]));
    let schema: Value =
        serde_json::from_str(include_str!("../schema/cli/1/task-show.json")).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&show), "{:?}", validator.validate(&show));
    let mut invalid = show.clone();
    invalid["task"]["saved"] = serde_json::json!("yes");
    assert!(!validator.is_valid(&invalid));
    let task = &show["task"];
    assert_eq!(task["id"], id);
    assert_eq!(task["title"], "active");
    assert_eq!(task["holder"], "starter");
    assert_eq!(task["stream"], "main");
    assert_eq!(task["base"], started["base"]);
    assert_eq!(task["head"], started["base"]);
    assert_eq!(task["worktree"], started["worktree"]);
    assert_eq!(task["work_items"], serde_json::json!([]));
    assert_eq!(task["revisions"], serde_json::json!([]));
    assert_eq!(task["records"], serde_json::json!([]));
    assert!(task["review"].is_null());
    let show_text = repo.run(&["task", "show", id]);
    for value in [id, "active", "starter", "main", "Review: not read"] {
        assert!(show_text.contains(value), "{show_text}");
    }
    assert_eq!(
        snapshot(repo.0.path()),
        before,
        "read-only commands changed files, refs, index or journal"
    );
}

#[test]
fn planned_task_shows_absent_holder_and_base_as_none() {
    let repo = Repo::new();
    let id = repo.run(&["task", "create", "planned"]);
    let before = snapshot(repo.0.path());
    let text = repo.run(&["task", "show", &id]);
    assert!(text.contains("Holder: none"), "{text}");
    assert!(text.contains("Base: none"), "{text}");
    let value: Value = serde_json::from_str(&repo.run(&["task", "show", &id, "--json"])).unwrap();
    assert!(value["task"]["holder"].is_null());
    assert!(value["task"]["base"].is_null());
    assert_eq!(snapshot(repo.0.path()), before);
}

#[test]
fn unreadable_task_keeps_holder_and_base_unknown() {
    use std::io::Write as _;
    use std::process::Stdio;
    let repo = Repo::new();
    let id = repo.run(&["task", "create", "broken"]);
    let index = repo.0.path().join("metadata-index");
    let git = |args: &[&str], input: Option<&[u8]>| {
        let mut child = Command::new("git")
            .current_dir(&repo.1)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.unwrap_or_default())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git(&["read-tree", "refs/stw/v2/state"], None);
    let blob = git(&["hash-object", "-w", "--stdin"], Some(b"not a task"));
    let entry = format!("100644,{blob},tasks/{}/{id}.cbor", &id[..2]);
    git(&["update-index", "--add", "--cacheinfo", &entry], None);
    let tree = git(&["write-tree"], None);
    let commit = git(
        &[
            "commit-tree",
            &tree,
            "-p",
            "refs/stw/v2/state",
            "-m",
            "broken task",
        ],
        None,
    );
    git(&["update-ref", "refs/stw/v2/state", &commit], None);
    let before = snapshot(repo.0.path());
    let text = repo.run(&["task", "show", &id]);
    assert!(text.contains("State: unreadable"), "{text}");
    assert!(text.contains("Holder: unknown"), "{text}");
    assert!(text.contains("Base: unknown"), "{text}");
    assert_eq!(snapshot(repo.0.path()), before);
}

#[test]
fn show_accepts_a_lowercase_task_id_and_prefix() {
    let repo = Repo::new();
    let id = loop {
        let id = repo.run(&["task", "create", "lowercase"]);
        if id[..8].bytes().any(|byte| byte.is_ascii_alphabetic()) {
            break id;
        }
    };
    let before = snapshot(repo.0.path());
    for input in [id.to_ascii_lowercase(), id[..8].to_ascii_lowercase()] {
        let value: Value =
            serde_json::from_str(&repo.run(&["task", "show", &input, "--json"])).unwrap();
        assert_eq!(value["task"]["id"], id);
        assert!(repo.run(&["task", "show", &input]).contains(&id));
    }
    assert_eq!(snapshot(repo.0.path()), before);
}

#[test]
fn ambiguous_prefix_names_every_matching_task() {
    let repo = Repo::new();
    let mut ids = Vec::new();
    for i in 0..33 {
        ids.push(repo.run(&["task", "create", &format!("item {i}")]));
    }
    let (a, b) = ids
        .iter()
        .enumerate()
        .find_map(|(i, a)| {
            ids[i + 1..]
                .iter()
                .find(|b| a[..1] == b[..1])
                .map(|b| (a, b))
        })
        .expect("33 IDs contain a shared one-character prefix");
    let out = repo.call(&["task", "show", &a[..1], "--json"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let schema: Value =
        serde_json::from_str(include_str!("../schema/cli/1/task-show.json")).unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    assert!(validator.is_valid(&body), "{:?}", validator.validate(&body));
    assert_eq!(body["writes"], serde_json::json!([]));
    let detail = body.to_string();
    assert!(detail.contains(a) && detail.contains(b), "{body}");
}

#[test]
fn show_distinguishes_a_finish_from_a_saved_revision() {
    let repo = Repo::new();
    let started: Value = serde_json::from_str(&repo.run(&[
        "task",
        "create",
        "finish and save",
        "--start",
        "--json",
    ]))
    .unwrap();
    let id = started["id"].as_str().unwrap();
    let tree = Path::new(started["worktree"].as_str().unwrap());
    std::fs::write(tree.join("file"), b"content\n").unwrap();
    let run_in = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(tree)
            .env("STW_ACTOR", "starter")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    };
    run_in(&["add", "file"]);
    run_in(&["commit", "-m", "a Record"]);
    run_in(&["task", "finish"]);
    let show =
        || -> Value { serde_json::from_str(&repo.run(&["task", "show", id, "--json"])).unwrap() };
    let finished = show();
    assert_eq!(finished["task"]["state"], "finished");
    assert_eq!(finished["task"]["saved"], false);
    assert_eq!(finished["task"]["revisions"], serde_json::json!([]));
    assert_eq!(finished["task"]["records"].as_array().unwrap().len(), 1);
    let revision = repo.run(&["task", "save", id]);
    let saved = show();
    assert_eq!(saved["task"]["state"], "finished");
    assert_eq!(saved["task"]["saved"], true);
    assert_eq!(saved["task"]["revisions"], serde_json::json!([revision]));
    assert!(saved["task"]["review"].is_null());
}

#[test]
fn show_reads_scoped_work_items_without_inventing_names() {
    use stw::task_storage::{Document, Entry, Id, Scope, WorkItemRef};
    let repo = Repo::new();
    let id = repo.run(&["task", "create", "with work items"]);
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let output = Command::new("git")
        .current_dir(&repo.1)
        .args(["show", &format!("refs/stw/v2/state:{path}")])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let Entry::Task(mut task) = Document::read(&output.stdout)
        .unwrap()
        .entry()
        .unwrap()
        .clone()
    else {
        panic!("Task")
    };
    task.items = vec![
        WorkItemRef {
            scope: Scope::Repository(Id([1; 13])),
            item: Id([2; 13]),
        },
        WorkItemRef {
            scope: Scope::Workspace(Id([3; 13])),
            item: Id([4; 13]),
        },
    ];
    let blob_path = repo.0.path().join("task.cbor");
    std::fs::write(&blob_path, Entry::Task(task).bytes().unwrap()).unwrap();
    let blob = repo.git(&["hash-object", "-w", blob_path.to_str().unwrap()]);
    let index = repo.0.path().join("state-index");
    let git_index = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&repo.1)
            .env("GIT_INDEX_FILE", &index)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    git_index(&["read-tree", "refs/stw/v2/state"]);
    git_index(&[
        "update-index",
        "--add",
        "--cacheinfo",
        &format!("100644,{blob},{path}"),
    ]);
    let tree = git_index(&["write-tree"]);
    let commit = repo.git(&[
        "commit-tree",
        &tree,
        "-p",
        "refs/stw/v2/state",
        "-m",
        "fixture",
    ]);
    repo.git(&["update-ref", "refs/stw/v2/state", &commit]);
    let show: Value = serde_json::from_str(&repo.run(&["task", "show", &id, "--json"])).unwrap();
    let items = show["task"]["work_items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{show}");
    assert_eq!(items[0]["scope"], "repository");
    assert_eq!(items[1]["scope"], "workspace");
    for item in items {
        assert_eq!(item["scope_id"].as_str().unwrap().len(), 21);
        assert_eq!(item["id"].as_str().unwrap().len(), 21);
        assert_eq!(item.as_object().unwrap().len(), 8, "{item}");
        // No item of these IDs is stored here: nothing else is claimed about them.
        for key in [
            "work_item",
            "title",
            "read_version",
            "current_version",
            "changed",
        ] {
            assert_eq!(item[key], Value::Null, "{item}");
        }
    }
}

#[test]
fn finished_task_observation_is_identical_in_linked_checkouts() {
    let repo = Repo::new();
    let started: Value = serde_json::from_str(&repo.run(&[
        "task",
        "create",
        "linked checkout",
        "--start",
        "--json",
    ]))
    .unwrap();
    let id = started["id"].as_str().unwrap();
    let tree = PathBuf::from(started["worktree"].as_str().unwrap());
    let nested = tree.join("nested");
    std::fs::create_dir(&nested).unwrap();
    let detached = repo.0.path().join("detached");
    repo.git(&[
        "worktree",
        "add",
        "--quiet",
        "--detach",
        detached.to_str().unwrap(),
    ]);
    std::fs::write(tree.join("file"), "content\n").unwrap();
    let run_at = |dir: &Path, args: &[&str]| -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(dir)
            .env("STW_ACTOR", "starter")
            .env("STW_TASK_WORKTREES", repo.0.path().join("worktrees"))
            .env_remove("STW_ROOT")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{dir:?} {args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    run_at(&tree, &["add", "file"]);
    run_at(&tree, &["commit", "-m", "a Record"]);
    run_at(&tree, &["task", "finish"]);
    let check = |expected: &str| {
        let before = snapshot(repo.0.path());
        for dir in [&repo.1, &tree, &nested, &detached] {
            let list: Value =
                serde_json::from_str(&run_at(dir, &["task", "list", "--json"])).unwrap();
            let row = list["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id)
                .unwrap();
            let show: Value =
                serde_json::from_str(&run_at(dir, &["task", "show", id, "--json"])).unwrap();
            let status: Value = serde_json::from_str(&run_at(dir, &["status", "--json"])).unwrap();
            let status_row = status["data"]["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id)
                .unwrap();
            assert_eq!(row["state"], expected, "list from {dir:?}");
            assert_eq!(show["task"]["state"], expected, "show from {dir:?}");
            assert_eq!(status_row["state"], expected, "status from {dir:?}");
        }
        assert_eq!(
            snapshot(repo.0.path()),
            before,
            "observation must not write"
        );
    };
    check("finished");
    run_at(&repo.1, &["task", "save", id]);
    check("finished");
    let shallow = repo.1.join(".git/shallow");
    std::fs::write(&shallow, format!("{}\n", repo.git(&["rev-parse", "HEAD"]))).unwrap();
    check("finished-stream-unknown");
    std::fs::remove_file(shallow).unwrap();
    let record = {
        let out = Command::new("git")
            .current_dir(&tree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    repo.git(&["commit", "--quiet", "--allow-empty", "-m", "advance stream"]);
    repo.git(&["cherry-pick", record.trim()]);
    assert_ne!(repo.git(&["rev-parse", "HEAD"]), record.trim());
    check("finished-on-stream");
}
