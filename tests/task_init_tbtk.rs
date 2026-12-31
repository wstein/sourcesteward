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
fn init_nit_names_remote_before_checking() {
    let temp = tempfile::tempdir().unwrap();
    git(
        temp.path(),
        &["init", "--bare", "-b", "main", "upstream.git"],
    );
    std::fs::create_dir(temp.path().join("repo")).unwrap();
    let repo = temp.path().join("repo");
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.name", "Example"]);
    git(&repo, &["config", "user.email", "example@example.test"]);
    git(&repo, &["remote", "add", "origin", "../upstream.git"]);
    let out = stw(&repo, &["init", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("checking") && err.contains("origin"), "{err}");
}
