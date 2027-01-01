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
