mod common;
use std::{fs, path::Path, process::{Command, Output}};
use common::Fx;
use serde_json::Value;

fn stw(path: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stw")).current_dir(path).args(args).output().unwrap()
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
    assert_eq!(stw(&fx.path, &["sync", "restore", "--root", root]).status.code(), Some(1));
}
#[test]
fn invalid_commit_plan_is_a_refusal() {
    let fx = Fx::new();
    let plan = fx.path.join("bad.json");
    fs::write(&plan, "{").unwrap();
    let out = stw(&fx.path, &["worktree", "commit-apply", plan.to_str().unwrap(), "--message", "test", "--json"]);
    let doc = json(&out, 2);
    assert_eq!(doc["outcome"], "refused", "{doc}");
}
#[test]
fn missing_default_branch_is_a_refusal() {
    let fx = Fx::new();
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("remote.git");
    assert!(Command::new("git").args(["init", "--bare", bare.to_str().unwrap()]).status().unwrap().success());
    assert!(Command::new("git").current_dir(&fx.path).args(["remote", "set-url", "origin", bare.to_str().unwrap()]).status().unwrap().success());
    assert!(Command::new("git").current_dir(&fx.path).args(["branch", "-m", "other"]).status().unwrap().success());
    let out = stw(&fx.path, &["push", "--dry-run", "--json"]);
    let doc = json(&out, 2);
    assert_eq!(doc["outcome"], "refused", "{doc}");
    assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
}
