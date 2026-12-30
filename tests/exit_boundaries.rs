mod common;
use common::Fx;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn stw(path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(path)
        .args(args)
        .output()
        .unwrap()
}
fn json(out: &Output, code: i32) -> Value {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn restore_unreadable_journal_is_a_failure() {
    let fx = Fx::new();
    fs::create_dir_all(fx.path.join(".git/stw")).unwrap();
    fs::write(fx.path.join(".git/stw/sync"), "not a directory").unwrap();
    let root = fx.path.to_str().unwrap();
    let out = stw(&fx.path, &["sync", "restore", "--root", root, "--json"]);
    let doc = json(&out, 1);
    assert_eq!(doc["summary"]["failed"], 1, "{doc}");
    assert!(doc["error"].is_null(), "{doc}");
    let text = stw(&fx.path, &["sync", "restore", "--root", root]);
    assert_eq!(text.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&text.stdout).contains("journal directory cannot be used"),
        "{text:?}"
    );
}
#[test]
fn invalid_commit_plan_is_a_refusal() {
    let fx = Fx::new();
    let plan = fx.path.join("bad.json");
    fs::write(&plan, "{").unwrap();
    let out = stw(
        &fx.path,
        &[
            "worktree",
            "commit-apply",
            plan.to_str().unwrap(),
            "--message",
            "test",
            "--json",
        ],
    );
    let doc = json(&out, 2);
    assert_eq!(doc["outcome"], "refused", "{doc}");
}
#[test]
fn missing_default_branch_is_a_refusal() {
    let fx = Fx::new();
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("remote.git");
    assert!(Command::new("git")
        .args(["init", "--bare", bare.to_str().unwrap()])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .current_dir(&fx.path)
        .args(["remote", "set-url", "origin", bare.to_str().unwrap()])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .current_dir(&fx.path)
        .args(["branch", "-m", "other"])
        .status()
        .unwrap()
        .success());
    let out = stw(&fx.path, &["push", "--dry-run", "--json"]);
    let doc = json(&out, 2);
    assert_eq!(doc["outcome"], "refused", "{doc}");
    assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
}
#[cfg(unix)]
#[test]
fn unreadable_topic_plan_is_a_read_failure() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::new();
    let path = fx.path.join("plan.json");
    fs::write(&path, "{}").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0)).unwrap();
    if fs::read(&path).is_ok() {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        return;
    }
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env_remove("STW_ACTOR")
        .args([
            "topic",
            "apply",
            path.to_str().unwrap(),
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let doc = json(&out, 1);
    assert_eq!(doc["error"]["code"], "plan-unreadable", "{doc}");
}
#[test]
fn absent_topic_plan_is_a_refusal() {
    let fx = Fx::new();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env_remove("STW_ACTOR")
        .args(["topic", "apply", "absent.json", "--dry-run", "--json"])
        .output()
        .unwrap();
    let doc = json(&out, 2);
    assert_eq!(doc["error"]["code"], "plan-unreadable", "{doc}");
}

#[cfg(unix)]
#[test]
fn cyclic_topic_plan_is_a_read_failure() {
    use std::os::unix::fs::symlink;
    let fx = Fx::new();
    symlink("loop.json", fx.path.join("loop.json")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env_remove("STW_ACTOR")
        .args(["topic", "apply", "loop.json", "--dry-run", "--json"])
        .output()
        .unwrap();
    let doc = json(&out, 1);
    assert_eq!(doc["error"]["code"], "plan-unreadable", "{doc}");
}
