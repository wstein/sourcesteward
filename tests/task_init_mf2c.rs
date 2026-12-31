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
fn init_nit_missing_local_origin_head_requires_explicit_stream() {
    let temp = tempfile::tempdir().unwrap();
    git(temp.path(), &["init", "-b", "main"]);
    git(temp.path(), &["config", "user.name", "Example"]);
    git(
        temp.path(),
        &["config", "user.email", "example@example.test"],
    );
    git(
        temp.path(),
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    let out = stw(temp.path(), &["init"]);
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--stream"),
        "{out:?}"
    );
    let refs = Command::new("git")
        .current_dir(temp.path())
        .args(["show-ref", "--verify", "refs/stw/v2/state"])
        .output()
        .unwrap();
    assert!(!refs.status.success());
}

