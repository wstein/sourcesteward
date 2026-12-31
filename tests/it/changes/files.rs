//! `stw add`, `forget` and `remove`: intent is recorded in the index, contents are read at commit.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

use super::change::{fake_git, fixture, git, json, run_with_path, start};
use crate::common::Fx;

fn stw(dir: &Path, args: &[&str]) -> Output {
    assert!(dir.is_absolute(), "unconfined");
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .stdin(Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let out = stw(dir, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// The refusal code of a command that must change nothing.
fn refused(dir: &Path, args: &[&str]) -> String {
    let index = dir_index(dir);
    let before = fs::read(&index).unwrap();
    let files = git(dir, &["status", "--porcelain", "--ignored"]);
    let out = stw(dir, &[args, &["--json"]].concat());
    assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
    assert_eq!(
        fs::read(&index).unwrap(),
        before,
        "{args:?} wrote the index"
    );
    assert_eq!(git(dir, &["status", "--porcelain", "--ignored"]), files);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["outcome"], "refused", "{doc}");
    doc["error"]["code"].as_str().unwrap().to_owned()
}

fn dir_index(dir: &Path) -> PathBuf {
    PathBuf::from(git(dir, &["rev-parse", "--absolute-git-dir"])).join("index")
}

fn status(dir: &Path) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(["status", "--porcelain", "--untracked-files=all"])
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

/// A repository with the committed files `a` and `sub/b`.
fn repo() -> Fx {
    let fx = fixture();
    fx.write("sub/b", "b\n");
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "sub"]);
    fx
}

#[test]
fn add_records_the_intent_and_a_later_commit_reads_the_contents() {
    let fx = repo();
    let (_, ws) = start(&fx.path);
    fs::write(ws.join("f"), "first\n").unwrap();
    ok(&ws, &["add", "f"]);
    assert_eq!(status(&ws), " A f\n");
    fs::write(ws.join("f"), "second\n").unwrap();
    json(&ws, &["commit", "-m", "feat: f"], 0);
    assert_eq!(git(&ws, &["show", "HEAD:f"]), "second");
    assert_eq!(status(&ws), "");
}

#[test]
fn an_ordinary_git_commit_takes_nothing_from_an_intent() {
    let fx = repo();
    fx.write("f", "f\n");
    ok(&fx.path, &["add", "f"]);
    let out = Command::new("git")
        .current_dir(&fx.path)
        .args(["commit", "-qm", "nothing"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(status(&fx.path), " A f\n");
}

#[test]
fn add_leaves_a_tracked_file_alone_and_brings_a_forgotten_one_back() {
    let fx = repo();
    fx.write("a", "edited\n");
    ok(&fx.path, &["add", "a"]);
    assert_eq!(status(&fx.path), " M a\n");
    ok(&fx.path, &["forget", "a"]);
    ok(&fx.path, &["add", "a"]);
    assert_eq!(status(&fx.path), " M a\n");
}

#[test]
fn add_refuses_as_a_whole_what_it_cannot_track() {
    let fx = repo();
    fx.write(".git/info/exclude", "*.log\n");
    fx.write("new", "n\n");
    fx.write("x.log", "x\n");
    assert_eq!(refused(&fx.path, &["add", "new", "x.log"]), "ignored-path");
    assert_eq!(refused(&fx.path, &["add", "new", "gone"]), "not-tracked");
    assert_eq!(refused(&fx.path, &["add", "new", "sub"]), "file-required");
    assert_eq!(refused(&fx.path, &["add", "../outside"]), "file-required");
    assert_eq!(refused(&fx.path, &["add", ".git/config"]), "file-required");
}

#[test]
fn paths_are_relative_to_the_current_directory_and_taken_literally() {
    let fx = repo();
    fx.write("sub/*", "star\n");
    fx.write("sub/c", "c\n");
    ok(&fx.path.join("sub"), &["add", "*"]);
    assert_eq!(status(&fx.path), " A sub/*\n?? sub/c\n");
    ok(&fx.path.join("sub"), &["rm", "../a"]);
    assert!(!fx.exists("a"));
}

#[test]
fn a_dry_run_writes_nothing() {
    let fx = repo();
    fx.write("f", "f\n");
    let index = fs::read(dir_index(&fx.path)).unwrap();
    for args in [&["add", "f"][..], &["forget", "a"], &["rm", "sub/b"]] {
        let text = ok(&fx.path, &[args, &["--dry-run", "--json"]].concat());
        let doc: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(doc["outcome"], "planned", "{doc}");
    }
    assert_eq!(fs::read(dir_index(&fx.path)).unwrap(), index);
    assert!(fx.exists("sub/b"));
}

#[test]
fn forget_keeps_the_file_and_the_next_commit_records_the_removal() {
    let fx = repo();
    fx.write("a", "local edit\n");
    let said = ok(&fx.path, &["forget", "a"]);
    assert!(said.contains("stays") && said.contains("ignore"), "{said}");
    assert_eq!(fx.read("a").unwrap(), "local edit\n");
    assert_eq!(status(&fx.path), "D  a\n?? a\n");
    git(&fx.path, &["commit", "-qm", "forget a"]);
    assert_eq!(git(&fx.path, &["ls-tree", "--name-only", "HEAD"]), "sub");
    assert_eq!(status(&fx.path), "?? a\n");
}

#[test]
fn forget_of_a_file_that_was_only_added_cancels_the_intent() {
    let fx = repo();
    fx.write("f", "f\n");
    ok(&fx.path, &["add", "f"]);
    ok(&fx.path, &["forget", "f"]);
    assert_eq!(status(&fx.path), "?? f\n");
    assert_eq!(fx.read("f").unwrap(), "f\n");
}

#[test]
fn forget_refuses_what_it_cannot_keep() {
    let fx = repo();
    fx.write("u", "u\n");
    assert_eq!(refused(&fx.path, &["forget", "u"]), "not-tracked");
    fx.write("a", "staged\n");
    git(&fx.path, &["add", "a"]);
    fx.write("a", "later\n");
    assert_eq!(refused(&fx.path, &["forget", "a"]), "staged-changes");
    fs::remove_file(fx.path.join("sub/b")).unwrap();
    assert_eq!(refused(&fx.path, &["forget", "sub/b"]), "missing-paths");
}

#[test]
fn remove_deletes_a_clean_tracked_file() {
    let fx = repo();
    ok(&fx.path, &["remove", "a", "sub/b"]);
    assert!(!fx.exists("a") && !fx.exists("sub/b"));
    assert_eq!(status(&fx.path), "D  a\nD  sub/b\n");
}

#[test]
fn remove_refuses_to_lose_contents() {
    let fx = repo();
    fx.write("sub/b", "edit\n");
    assert_eq!(refused(&fx.path, &["rm", "a", "sub/b"]), "uncommitted-work");
    git(&fx.path, &["add", "sub/b"]);
    assert_eq!(refused(&fx.path, &["rm", "sub/b"]), "staged-changes");
    fx.write("new", "n\n");
    assert_eq!(refused(&fx.path, &["rm", "new"]), "not-tracked");
    ok(&fx.path, &["add", "new"]);
    let out = stw(&fx.path, &["rm", "new"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("stw forget"), "{said}");
    assert_eq!(fx.read("new").unwrap(), "n\n");
}

#[test]
fn a_missing_file_needs_after() {
    let fx = repo();
    assert_eq!(refused(&fx.path, &["rm", "--after", "a"]), "file-present");
    fs::remove_file(fx.path.join("a")).unwrap();
    assert_eq!(refused(&fx.path, &["rm", "a"]), "missing-paths");
    ok(&fx.path, &["rm", "--after", "a"]);
    assert_eq!(status(&fx.path), "D  a\n");
    // an intent whose file is gone is only cancelled
    fx.write("f", "f\n");
    ok(&fx.path, &["add", "f"]);
    fs::remove_file(fx.path.join("f")).unwrap();
    ok(&fx.path, &["rm", "--after", "f"]);
    assert_eq!(status(&fx.path), "D  a\n");
}

/// A changed file time alone is no edit, and reading it must not rewrite the index.
#[test]
fn a_touched_file_is_still_clean() {
    let fx = repo();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(100);
    for name in ["a", "sub/b"] {
        let file = fs::File::options().append(true).open(fx.path.join(name));
        file.unwrap().set_modified(later).unwrap();
    }
    let index = fs::read(dir_index(&fx.path)).unwrap();
    ok(&fx.path, &["rm", "--dry-run", "a"]);
    assert_eq!(fs::read(dir_index(&fx.path)).unwrap(), index);
    ok(&fx.path, &["rm", "a"]);
    assert_eq!(status(&fx.path), "D  a\n");
}

#[test]
fn a_commit_killed_before_head_moved_is_repaired_by_the_next_file_command() {
    let fx = repo();
    let (_, ws) = start(&fx.path);
    let dir = fx.path.join(".git/fake");
    fs::create_dir_all(&dir).unwrap();
    let path = fake_git(
        &dir,
        "case \"$*\" in *' commit '*) kill -9 $PPID; exit 1;; esac",
    );
    fs::write(ws.join("a"), "edit\n").unwrap();
    let killed = run_with_path(&ws, &["commit", "-m", "feat: a"], &path);
    assert!(!killed.status.success());
    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    assert!(admin.join("index.lock").exists());
    fs::write(ws.join("f"), "f\n").unwrap();
    ok(&ws, &["add", "f"]);
    assert!(!admin.join("index.lock").exists());
    assert_eq!(status(&ws), " M a\n A f\n");
}

#[test]
fn a_commit_killed_after_head_moved_is_published_before_a_file_command() {
    let fx = repo();
    let (_, ws) = start(&fx.path);
    let dir = fx.path.join(".git/fake");
    fs::create_dir_all(&dir).unwrap();
    let path = fake_git(
        &dir,
        &format!(
            "case \"$*\" in *' commit '*) '{}' \"$@\"; kill -9 $PPID; exit 1;; esac",
            super::change::real_git().display()
        ),
    );
    fs::write(ws.join("a"), "edit\n").unwrap();
    let killed = run_with_path(&ws, &["commit", "-m", "feat: a"], &path);
    assert!(!killed.status.success());
    ok(&ws, &["forget", "sub/b"]);
    assert_eq!(status(&ws), "D  sub/b\n?? sub/b\n");
}

fn hint(dir: &Path, args: &[&str]) -> (String, String) {
    let out = stw(dir, &[args, &["--json"]].concat());
    assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    (
        doc["error"]["message"].as_str().unwrap().to_owned(),
        doc["error"]["next"][0]["command"]
            .as_str()
            .unwrap()
            .to_owned(),
    )
}

#[test]
fn a_name_that_names_nothing_is_not_sent_to_rm_after() {
    let fx = repo();
    for args in [
        &["add", "nosuch"][..],
        &["forget", "nosuch"],
        &["rm", "nosuch"],
    ] {
        let (message, next) = hint(&fx.path, args);
        assert!(message.contains("no such file"), "{message}");
        assert!(!next.contains("--after"), "{next}");
    }
}

#[test]
fn a_hint_names_the_path_from_the_current_directory_and_quotes_it() {
    let fx = repo();
    fx.write("sub/b", "edit\n");
    let (_, next) = hint(&fx.path.join("sub"), &["rm", "b"]);
    assert_eq!(next, "git diff -- b");
    fx.write("sub/d e", "n\n");
    fx.write("top", "n\n");
    let (_, next) = hint(&fx.path.join("sub"), &["rm", "d e"]);
    assert_eq!(next, "git status -- 'd e'");
    let (_, next) = hint(&fx.path.join("sub"), &["rm", "../top"]);
    assert_eq!(next, "git status -- ../top");
}

#[test]
fn a_path_through_a_linked_directory_is_refused() {
    let fx = repo();
    std::os::unix::fs::symlink("sub", fx.path.join("link")).unwrap();
    for args in [&["rm", "link/b"][..], &["forget", "link/b"]] {
        assert_eq!(refused(&fx.path, args), "file-required");
    }
}

#[test]
fn a_dry_run_leaves_an_interrupted_commit_as_it_is() {
    let fx = repo();
    let (_, ws) = start(&fx.path);
    let dir = fx.path.join(".git/fake");
    fs::create_dir_all(&dir).unwrap();
    let path = fake_git(
        &dir,
        "case \"$*\" in *' commit '*) kill -9 $PPID; exit 1;; esac",
    );
    fs::write(ws.join("a"), "edit\n").unwrap();
    let killed = run_with_path(&ws, &["commit", "-m", "feat: a"], &path);
    assert!(!killed.status.success());
    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    let (message, _) = hint(&ws, &["forget", "sub/b", "--dry-run"]);
    assert!(message.contains("interrupted"), "{message}");
    assert!(admin.join("index.lock").exists());
    assert!(admin.join("stw-commit-pending").exists());
}
