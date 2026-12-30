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
#[test]
fn missing_commit_plan_refuses_without_writes() {
    let fx = Fx::new();
    let out = stw(
        &fx.path,
        &[
            "worktree",
            "commit-apply",
            "absent.json",
            "--message",
            "test",
            "--json",
        ],
    );
    let doc = json(&out, 2);
    assert_eq!(doc["outcome"], "refused", "{doc}");
}
#[cfg(unix)]
#[test]
fn unreadable_commit_plan_is_a_failure() {
    use std::os::unix::fs::symlink;
    let fx = Fx::new();
    symlink("loop.json", fx.path.join("loop.json")).unwrap();
    let out = stw(
        &fx.path,
        &[
            "worktree",
            "commit-apply",
            "loop.json",
            "--message",
            "test",
            "--json",
        ],
    );
    let doc = json(&out, 1);
    assert_eq!(doc["outcome"], "refused", "{doc}");
}
#[cfg(unix)]
#[test]
fn wake_refusal_and_state_read_failure_have_distinct_codes() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::new();
    let home = tempfile::tempdir().unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env_clear()
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(["message", "wake"])
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        vec!["--as", "worker", "--once", "--json"],
        vec!["--as", "all", "--once", "--json"],
        vec!["--as", "worker", "--json"],
    ] {
        let out = invoke(&args);
        let doc = json(&out, 2);
        assert_eq!(doc["outcome"], "refused", "{doc}");
        assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
    }
    let program = home.path().join("fake");
    fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let conf = home.path().join(".config/stw");
    fs::create_dir_all(&conf).unwrap();
    fs::write(
        conf.join("wake.json"),
        serde_json::json!({"commands":{"worker":[program]}}).to_string(),
    )
    .unwrap();
    let dir = home.path().join(".local/state/stw-wake/worker");
    fs::create_dir_all(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.join("state.json"), "{").unwrap();
    let out = invoke(&["--as", "worker", "--once", "--json"]);
    let doc = json(&out, 1);
    assert_eq!(doc["outcome"], "failed", "{doc}");
    assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
}
#[test]
fn missing_saved_worktree_plans_are_refused() {
    let fx = Fx::new();
    let base = fx.commit(None, &[], "base");
    fx.branch("main", base);
    fx.set_head("main");
    assert!(Command::new("git")
        .current_dir(&fx.path)
        .args(["read-tree", "HEAD"])
        .status()
        .unwrap()
        .success());
    for args in [
        vec![
            "worktree",
            "checkpoint",
            "--task",
            "t",
            "--apply-plan",
            "absent.json",
            "--json",
        ],
        vec!["worktree", "add-apply", "absent.json", "--json"],
    ] {
        let out = stw(&fx.path, &args);
        let doc = json(&out, 2);
        assert_eq!(doc["outcome"], "refused", "{doc}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("saved worktree plan not found"),
            "{doc}"
        );
    }
}

#[cfg(unix)]
#[test]
fn unreadable_saved_worktree_plans_are_failures() {
    use std::os::unix::fs::symlink;
    let fx = Fx::new();
    let base = fx.commit(None, &[], "base");
    fx.branch("main", base);
    fx.set_head("main");
    assert!(Command::new("git")
        .current_dir(&fx.path)
        .args(["read-tree", "HEAD"])
        .status()
        .unwrap()
        .success());
    symlink("loop.json", fx.path.join("loop.json")).unwrap();
    for args in [
        vec![
            "worktree",
            "checkpoint",
            "--task",
            "t",
            "--apply-plan",
            "loop.json",
            "--json",
        ],
        vec!["worktree", "add-apply", "loop.json", "--json"],
    ] {
        let out = stw(&fx.path, &args);
        let doc = json(&out, 1);
        assert_eq!(doc["outcome"], "refused", "{doc}");
        if doc["schema_version"] == 5 {
            assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
        }
    }
}
