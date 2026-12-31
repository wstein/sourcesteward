#[path = "common/isolate.rs"]
mod isolate;
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}
fn stw(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn init_nit_bare_repository_from_subdirectory() {
    let temp = tempfile::tempdir().unwrap();
    git(temp.path(), &["init", "--bare", "-b", "main", "x.git"]);
    let bare = temp.path().join("x.git");
    git(&bare, &["config", "user.name", "Example"]);
    git(&bare, &["config", "user.email", "example@example.test"]);
    let subdir = bare.join("nested");
    std::fs::create_dir(&subdir).unwrap();
    let out = stw(&subdir, &["init", "--stream", "main", "--json"]);
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn init_opens_git_dir_with_external_worktree_without_dot_git() {
    let temp = tempfile::tempdir().unwrap();
    git(temp.path(), &["init", "--bare", "-b", "main", "x.git"]);
    let gitdir = temp.path().join("x.git");
    let worktree = temp.path().join("checkout");
    std::fs::create_dir(&worktree).unwrap();
    git(&gitdir, &["config", "core.bare", "false"]);
    git(
        &gitdir,
        &["config", "core.worktree", worktree.to_str().unwrap()],
    );
    git(&gitdir, &["config", "user.name", "Example"]);
    git(&gitdir, &["config", "user.email", "example@example.test"]);
    assert!(!worktree.join(".git").exists());
    let out = stw(&gitdir, &["init", "--stream", "main", "--json"]);
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn init_external_worktree_still_refuses_open_legacy_change() {
    let temp = tempfile::tempdir().unwrap();
    git(temp.path(), &["init", "--bare", "-b", "main", "x.git"]);
    let gitdir = temp.path().join("x.git");
    let worktree = temp.path().join("checkout");
    std::fs::create_dir(&worktree).unwrap();
    git(&gitdir, &["config", "core.bare", "false"]);
    git(
        &gitdir,
        &["config", "core.worktree", worktree.to_str().unwrap()],
    );
    git(&gitdir, &["config", "user.name", "Example"]);
    git(&gitdir, &["config", "user.email", "example@example.test"]);
    let value = temp.path().join("legacy.json");
    std::fs::write(&value, b"{}\n").unwrap();
    let hash = Command::new("git")
        .current_dir(&gitdir)
        .args(["hash-object", "-w", value.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(hash.status.success(), "{hash:?}");
    let oid = String::from_utf8(hash.stdout).unwrap();
    git(
        &gitdir,
        &[
            "update-ref",
            "refs/stw/changes/TSA97GK7GX5GD/meta",
            oid.trim(),
        ],
    );
    let out = stw(&gitdir, &["init", "--stream", "main"]);
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("finish open Changes"),
        "{out:?}"
    );
}
