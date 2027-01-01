#[path = "common/isolate.rs"]
mod isolate;

use serde_json::Value;
use std::process::Command;

#[test]
fn standalone_status_shows_tasks_records_and_files_without_writing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("repo");
    std::fs::create_dir(&root).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Example"]);
    git(&["config", "user.email", "example@example.test"]);
    git(&["commit", "--allow-empty", "-m", "first"]);
    let run = |cwd: &std::path::Path, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(cwd)
            .env("STW_ACTOR", "starter")
            .env_remove("STW_ROOT")
            .env("GIT_CEILING_DIRECTORIES", temp.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let plain: Value = serde_json::from_str(&run(&root, &["status", "--files", "--json"])).unwrap();
    assert_eq!(plain["data"], serde_json::json!({"files":[]}));
    run(&root, &["init"]);
    let empty: Value = serde_json::from_str(&run(&root, &["status", "--json"])).unwrap();
    assert_eq!(empty["data"]["tasks"], serde_json::json!([]));
    assert!(empty["data"]["task"].is_null());
    let planned: Value = serde_json::from_str(&run(
        &root,
        &["task", "create", "status task", "--start", "--json"],
    ))
    .unwrap();
    let path = std::path::Path::new(planned["worktree"].as_str().unwrap());
    std::fs::write(path.join("one"), "tracked").unwrap();
    run(path, &["add", "one"]);
    let head = run(path, &["commit", "-m", "first Record"]);
    std::fs::write(path.join("two"), "untracked").unwrap();
    std::fs::write(root.join("main-file"), "visible").unwrap();
    let refs = git(&["show-ref"]);
    let text = run(&root, &["status"]);
    assert!(text.contains(planned["id"].as_str().unwrap()), "{text}");
    assert!(text.contains("status task"), "{text}");
    assert!(text.contains("main-file"), "{text}");
    let main: Value = serde_json::from_str(&run(&root, &["status", "--json"])).unwrap();
    assert!(main["data"]["task"].is_null());
    assert_eq!(main["data"]["tasks"][0]["id"], planned["id"]);
    let status: Value = serde_json::from_str(&run(path, &["st", "--json"])).unwrap();
    assert_eq!(status["data"]["task"]["id"], planned["id"]);
    assert_eq!(status["data"]["task"]["records"][0], head.trim());
    assert_eq!(status["data"]["files"][0]["path"], "two");
    assert_eq!(status["data"]["task"]["holder"], "starter");
    assert_eq!(status["data"]["task"]["base"], planned["base"]);
    assert_eq!(status["data"]["task"]["stream_tip"], planned["base"]);
    assert_eq!(status["data"]["task"]["blockers"], serde_json::json!([]));
    let local = run(path, &["status"]);
    for part in [head.trim(), "untracked two", "status task"] {
        assert!(local.contains(part), "{local}");
    }
    assert_eq!(status["writes"], serde_json::json!([]));
    assert_eq!(refs, git(&["show-ref"]));
    git(&["commit", "--allow-empty", "-m", "advance Stream"]);
    let tip = git(&["rev-parse", "HEAD"]);
    let before = git(&["show-ref"]);
    let stale: Value = serde_json::from_str(&run(path, &["status", "--json"])).unwrap();
    assert_eq!(stale["data"]["task"]["stream_tip"], tip);
    assert_eq!(stale["data"]["task"]["base"], planned["base"]);
    assert_eq!(
        stale["data"]["task"]["blockers"][0],
        "Task base differs from Stream tip"
    );
    assert_eq!(before, git(&["show-ref"]));
    assert_eq!(stale["data"]["task"]["rewritten_records"], 0);

    git(&[
        "-C",
        path.to_str().unwrap(),
        "commit",
        "--amend",
        "-m",
        "external edit",
    ]);
    let changed = git(&["-C", path.to_str().unwrap(), "rev-parse", "HEAD"]);
    let before = git(&["show-ref"]);
    let edited: Value = serde_json::from_str(&run(path, &["status", "--json"])).unwrap();
    let task = &edited["data"]["task"];
    assert_eq!(task["rewritten_records"], 1, "{task}");
    assert_eq!(task["records"][0], head.trim());
    assert_eq!(task["unrecorded"][0], changed);
    assert_eq!(task["review_impact"], Value::Null);
    assert_eq!(before, git(&["show-ref"]));
}
