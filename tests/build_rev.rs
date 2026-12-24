//! `build.rs` is compiled by itself and run against fixture directories: what it prints for `STW_BUILD_REV`.
#[path = "common/isolate.rs"]
mod isolate;

use std::path::{Path, PathBuf};
use std::process::Command;

/// Compile `build.rs` of this package once per test into `out` and return the program.
fn build_script(out: &Path) -> PathBuf {
    let program = out.join("build-script");
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs");
    let status = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .args(["--edition", "2021", "-o"])
        .arg(&program)
        .arg(&source)
        .status()
        .unwrap();
    assert!(status.success(), "build.rs does not compile");
    program
}

/// Run the script for the manifest directory `dir` with `env` (the variable unset when `None`) and return stdout.
fn run(program: &Path, dir: &Path, env: Option<&str>) -> String {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("CARGO_MANIFEST_DIR", dir);
    for name in isolate::VARS {
        if let Some(value) = std::env::var_os(name) {
            cmd.env(name, value);
        }
    }
    if let Some(v) = env {
        cmd.env("STW_BUILD_REV", v);
    }
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn rev_line(stdout: &str) -> Option<&str> {
    stdout
        .lines()
        .find_map(|l| l.strip_prefix("cargo:rustc-env=STW_BUILD_REV="))
}

fn git(dir: &Path, args: &[&str]) {
    let st = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

fn repo_with_commit() -> (tempfile::TempDir, String) {
    let tmp = tempfile::tempdir().unwrap();
    git(tmp.path(), &["init", "-q"]);
    std::fs::write(tmp.path().join("a.txt"), "a\n").unwrap();
    git(tmp.path(), &["add", "a.txt"]);
    git(tmp.path(), &["commit", "-q", "-m", "one"]);
    let head = Command::new("git")
        .arg("-C")
        .arg(tmp.path())
        .args(["rev-parse", "--short=8", "HEAD"])
        .output()
        .unwrap();
    let head = String::from_utf8(head.stdout).unwrap().trim().to_string();
    (tmp, head)
}

#[test]
fn the_environment_variable_wins_over_git() {
    let out = tempfile::tempdir().unwrap();
    let program = build_script(out.path());
    let (repo, _) = repo_with_commit();
    let text = run(&program, repo.path(), Some("0123abcd.dirty"));
    assert_eq!(rev_line(&text), Some("0123abcd.dirty"), "{text}");
}

#[test]
fn an_invalid_variable_is_ignored_and_without_git_nothing_is_set() {
    let out = tempfile::tempdir().unwrap();
    let program = build_script(out.path());
    let plain = tempfile::tempdir().unwrap();
    for bad in ["", "unknown", "ABCDEF", "ab cd", "ab12\ncd34", "ab12cd34+x"] {
        let text = run(&program, plain.path(), Some(bad));
        assert_eq!(rev_line(&text), None, "{bad:?}: {text}");
    }
    assert_eq!(rev_line(&run(&program, plain.path(), None)), None);
}

#[test]
fn an_invalid_variable_falls_back_to_git() {
    let out = tempfile::tempdir().unwrap();
    let program = build_script(out.path());
    let (repo, head) = repo_with_commit();
    let text = run(&program, repo.path(), Some("not hex"));
    assert_eq!(rev_line(&text), Some(head.as_str()), "{text}");
}

#[test]
fn git_gives_the_short_hash_and_dirty_marks_unsaved_work() {
    let out = tempfile::tempdir().unwrap();
    let program = build_script(out.path());
    let (repo, head) = repo_with_commit();
    assert_eq!(head.len(), 8);
    let clean = run(&program, repo.path(), None);
    assert_eq!(rev_line(&clean), Some(head.as_str()), "{clean}");
    std::fs::write(repo.path().join("a.txt"), "changed\n").unwrap();
    let dirty = run(&program, repo.path(), None);
    assert_eq!(
        rev_line(&dirty),
        Some(format!("{head}.dirty").as_str()),
        "{dirty}"
    );
}

#[test]
fn a_git_directory_without_commits_sets_nothing() {
    let out = tempfile::tempdir().unwrap();
    let program = build_script(out.path());
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    let text = run(&program, repo.path(), None);
    assert_eq!(rev_line(&text), None, "{text}");
}

#[test]
fn the_script_names_what_makes_it_run_again() {
    let out = tempfile::tempdir().unwrap();
    let program = build_script(out.path());
    let (repo, _) = repo_with_commit();
    let text = run(&program, repo.path(), None);
    for line in [
        "cargo:rerun-if-env-changed=STW_BUILD_REV",
        &format!("cargo:rerun-if-changed={}/.git/HEAD", repo.path().display()),
    ] {
        assert!(text.lines().any(|l| l == line), "{line}\n{text}");
    }
}
