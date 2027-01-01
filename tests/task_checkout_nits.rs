#[path = "common/isolate.rs"]
mod isolate;

use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn bare_dot_git_uses_the_project_directory_as_checkout_folder() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let owner = temp.path().join("owner");
    let project = temp.path().join("project");
    for dir in [&source, &owner, &project] {
        std::fs::create_dir(dir).unwrap();
    }
    for dir in [&source, &owner] {
        git(dir, &["init", "-b", "main"]);
        git(dir, &["config", "user.name", "Example"]);
        git(dir, &["config", "user.email", "example@example.test"]);
        git(dir, &["commit", "--allow-empty", "-m", "initial"]);
    }
    let initialized = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&source)
        .arg("init")
        .output()
        .unwrap();
    assert!(initialized.status.success(), "{initialized:?}");
    let bare = project.join(".git");
    git(&source, &["clone", "--bare", ".", bare.to_str().unwrap()]);
    git(&bare, &["config", "user.name", "Example"]);
    git(&bare, &["config", "user.email", "example@example.test"]);
    git(
        &bare,
        &[
            "fetch",
            source.to_str().unwrap(),
            "refs/stw/v2/state:refs/stw/v2/state",
        ],
    );
    let parent = owner.join("custom");
    let result = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&bare)
        .env("STW_ACTOR", "starter")
        .env("STW_TASK_WORKTREES", &parent)
        .env("GIT_CEILING_DIRECTORIES", temp.path().parent().unwrap())
        .args(["task", "create", "bare checkout", "--start", "--json"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    let doc: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    let checkout = Path::new(doc["worktree"].as_str().unwrap());
    assert_eq!(checkout.parent(), Some(parent.join("project").as_path()));
    assert_eq!(git(&owner, &["status", "--porcelain"]), "");
}

fn bare_repository_checkout_can_add_commit_and_finish(custom_parent: bool) {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("source");
    let bare = temp.path().join("bare.git");
    std::fs::create_dir(&source).unwrap();
    git(&source, &["init", "-b", "main"]);
    git(&source, &["config", "user.name", "Example"]);
    git(&source, &["config", "user.email", "example@example.test"]);
    git(&source, &["commit", "--allow-empty", "-m", "initial"]);
    let init = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&source)
        .arg("init")
        .output()
        .unwrap();
    assert!(init.status.success(), "{init:?}");
    git(&source, &["clone", "--bare", ".", bare.to_str().unwrap()]);
    git(&bare, &["config", "user.name", "Example"]);
    git(&bare, &["config", "user.email", "example@example.test"]);
    git(
        &bare,
        &[
            "fetch",
            source.to_str().unwrap(),
            "refs/stw/v2/state:refs/stw/v2/state",
        ],
    );
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .current_dir(&bare)
        .env("STW_ACTOR", "starter")
        .env("GIT_CEILING_DIRECTORIES", temp.path().parent().unwrap())
        .args(["task", "create", "bare checkout", "--start", "--json"]);
    if custom_parent {
        command.env("STW_TASK_WORKTREES", temp.path().join("checkouts"));
    } else {
        command.env_remove("STW_TASK_WORKTREES");
    }
    let start = command.output().unwrap();
    assert!(start.status.success(), "{start:?}");
    let doc: serde_json::Value = serde_json::from_slice(&start.stdout).unwrap();
    let checkout = Path::new(doc["worktree"].as_str().unwrap());
    std::fs::write(checkout.join("file.txt"), "work\n").unwrap();
    for args in [
        &["add", "--", "file.txt"][..],
        &["commit", "-m", "work"][..],
        &["task", "finish", "--save"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(checkout)
            .env("STW_ACTOR", "starter")
            .env("GIT_CEILING_DIRECTORIES", temp.path().parent().unwrap())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "stw {args:?}: {output:?}");
    }
}

#[test]
fn bare_checkout_with_default_parent_is_usable() {
    bare_repository_checkout_can_add_commit_and_finish(false);
}

#[test]
fn bare_checkout_with_configured_parent_is_usable() {
    bare_repository_checkout_can_add_commit_and_finish(true);
}
