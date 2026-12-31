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

/// The report of the top-level command `args`.
fn record(dir: &Path, args: &[&str], exit: i32) -> Value {
    let out = stw(dir, &[args, &["--json"]].concat());
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

/// A Change over `repo()` that also holds the link `l`, with key files ignored.
fn replaceable() -> (Fx, PathBuf) {
    let fx = repo();
    fx.write(".gitignore", "*.key\nbuild/\n");
    std::os::unix::fs::symlink("a", fx.path.join("l")).unwrap();
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "ignore and link"]);
    let (_, ws) = start(&fx.path);
    (fx, ws)
}

/// What the last commit changed, as `status path` lines.
fn changed(ws: &Path) -> String {
    git(
        ws,
        &["show", "--name-status", "--no-renames", "--format=", "HEAD"],
    )
}

#[test]
fn a_folder_in_the_place_of_a_file_records_the_removal_and_takes_nothing_below() {
    let (_fx, ws) = replaceable();
    for (path, ignored) in [("a", "a/x.key"), ("l", "l/build/out")] {
        fs::remove_file(ws.join(path)).unwrap();
        fs::create_dir_all(ws.join(ignored).parent().unwrap()).unwrap();
        fs::write(ws.join(ignored), "secret\n").unwrap();
    }
    let plan = record(&ws, &["commit", "--dry-run"], 0);
    assert_eq!(plan["items"], serde_json::json!(["a", "l"]), "{plan}");
    fs::write(ws.join("a/new"), "new\n").unwrap();
    assert_eq!(refused(&ws, &["commit", "-m", "m"]), "untracked-files");
    record(&ws, &["commit", "-m", "m", "--tracked"], 0);
    assert_eq!(changed(&ws), "D\ta\nD\tl");
    assert!(ws.join("a/x.key").exists());
    assert_eq!(status(&ws), "?? a/new\n");
}

#[test]
fn a_file_added_below_a_replaced_one_is_committed_and_the_ignored_one_is_not() {
    let (_fx, ws) = replaceable();
    fs::remove_file(ws.join("a")).unwrap();
    fs::create_dir(ws.join("a")).unwrap();
    fs::write(ws.join("a/x.key"), "secret\n").unwrap();
    fs::write(ws.join("a/new"), "new\n").unwrap();
    ok(&ws, &["add", "a/new"]);
    record(&ws, &["commit", "-m", "m"], 0);
    assert_eq!(changed(&ws), "D\ta\nA\ta/new");
    assert_eq!(status(&ws), "");
}

#[test]
fn an_amend_takes_the_removal_of_a_replaced_file_only() {
    let (_fx, ws) = replaceable();
    fs::write(ws.join("sub/b"), "more\n").unwrap();
    record(&ws, &["commit", "-m", "m"], 0);
    fs::remove_file(ws.join("a")).unwrap();
    fs::create_dir(ws.join("a")).unwrap();
    fs::write(ws.join("a/x.key"), "secret\n").unwrap();
    ok(&ws, &["rm", "--after", "a"]);
    ok(&ws, &["amend", "-m", "m"]);
    assert_eq!(changed(&ws), "D\ta\nM\tsub/b");
}

#[test]
fn a_parent_that_became_a_link_records_the_removal() {
    let (fx, ws) = replaceable();
    fs::remove_dir_all(ws.join("sub")).unwrap();
    fs::create_dir(fx.path.join("elsewhere")).unwrap();
    fs::write(fx.path.join("elsewhere/b"), "other\n").unwrap();
    std::os::unix::fs::symlink(fx.path.join("elsewhere"), ws.join("sub")).unwrap();
    record(&ws, &["commit", "-m", "m", "--tracked"], 0);
    assert_eq!(changed(&ws), "D\tsub/b");
}

#[test]
fn a_plan_sum_of_files_holds_only_for_what_was_planned() {
    let (_fx, ws) = replaceable();
    fs::write(ws.join("a"), "one\n").unwrap();
    let plan = |args: &[&str]| {
        let args = [&["commit", "--dry-run"], args].concat();
        record(&ws, &args, 0)["plan_sum"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let sum = plan(&[]);
    let stale = |args: &[&str]| {
        let args = [&["commit", "-m", "m", "--plan-sum", &sum], args].concat();
        assert_eq!(refused(&ws, &args), "plan-changed", "{args:?}");
    };
    fs::write(ws.join("a"), "two\n").unwrap();
    stale(&[]);
    fs::write(ws.join("a"), "one\n").unwrap();
    assert_eq!(plan(&[]), sum);
    let mode = |mode| {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(ws.join("a"), fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o755);
    stale(&[]);
    mode(0o644);
    git(&ws, &["add", "a"]);
    stale(&[]);
    git(&ws, &["restore", "--staged", "a"]);
    fs::write(ws.join("sub/b"), "more\n").unwrap();
    stale(&[]);
    stale(&["sub/b"]);
    record(&ws, &["commit", "-m", "m", "--plan-sum", &sum, "a"], 0);
}

/// Commit with a `git` that runs `before` once, when the record reads the files.
fn commit_meanwhile(ws: &Path, before: &str, args: &[&str]) -> Value {
    let bin = tempfile::tempdir().unwrap();
    let body = format!("case \"$*\" in *\"update-index --add\"*) {before} ;; esac");
    let path = fake_git(bin.path(), &body);
    let args = [&["commit", "-m", "m", "--json"], args].concat();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(ws)
        .env("PATH", path)
        .stdin(Stdio::null())
        .args(&args)
        .output()
        .unwrap();
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

#[test]
fn a_file_changed_after_the_check_is_not_committed() {
    let (_fx, ws) = replaceable();
    let head = git(&ws, &["rev-parse", "HEAD"]);
    fs::write(ws.join("a"), "checked\n").unwrap();
    let plan = record(&ws, &["commit", "--dry-run"], 0);
    let sum = plan["plan_sum"].as_str().unwrap();
    let edit = format!("echo later > '{}'", ws.join("a").display());
    let doc = commit_meanwhile(&ws, &edit, &["--plan-sum", sum]);
    assert_eq!(doc["error"]["code"], "plan-changed", "{doc}");
    // without --plan-sum the record still rests on what was looked at first
    fs::write(ws.join("a"), "checked\n").unwrap();
    let doc = commit_meanwhile(&ws, &edit, &[]);
    assert_eq!(doc["error"]["code"], "plan-changed", "{doc}");
    // a folder that takes the place of the file must bring nothing with it
    let a = ws.join("a").display().to_string();
    let swap = format!("rm '{a}'; mkdir '{a}'; echo s > '{a}/x.key'");
    let doc = commit_meanwhile(&ws, &swap, &[]);
    assert_eq!(doc["error"]["code"], "plan-changed", "{doc}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert!(!dir_index(&ws).with_file_name("index.lock").exists());
}

#[test]
fn a_sparse_checkout_commits_with_and_without_a_sparse_index() {
    for sparse in ["--sparse-index", "--no-sparse-index"] {
        let fx = repo();
        fx.write("keep/k", "k\n");
        git(&fx.path, &["add", "-A"]);
        git(&fx.path, &["commit", "-qm", "keep"]);
        let (_, ws) = start(&fx.path);
        git(&ws, &["sparse-checkout", "set", sparse, "keep"]);
        fs::write(ws.join("keep/k"), "new\n").unwrap();
        fs::write(ws.join("keep/added"), "added\n").unwrap();
        ok(&ws, &["add", "keep/added"]);
        let plan = record(&ws, &["commit", "--dry-run"], 0);
        assert_eq!(plan["items"], serde_json::json!(["keep/added", "keep/k"]));
        record(&ws, &["commit", "-m", "m"], 0);
        assert_eq!(changed(&ws), "A\tkeep/added\nM\tkeep/k", "{sparse}");
        assert_eq!(status(&ws), "", "{sparse}");
        assert_eq!(git(&ws, &["show", "HEAD:sub/b"]), "b", "{sparse}");
        fs::write(ws.join("keep/k"), "again\n").unwrap();
        ok(&ws, &["amend", "-m", "m"]);
        assert_eq!(status(&ws), "", "{sparse}");
    }
}

/// Where a commit is killed: while it reads the files, before Git commits and after it did.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kill {
    Reading,
    BeforeCommit,
    AfterCommit,
}

#[test]
fn a_killed_commit_or_amend_loses_nothing() {
    let kinds: [&[&str]; 4] = [
        &["commit", "-m", "two"],
        &["commit", "-m", "two", "--hunk"],
        &["amend", "-m", "two"],
        &["amend", "-m", "two", "--hunk"],
    ];
    for args in kinds {
        for point in [Kill::Reading, Kill::BeforeCommit, Kill::AfterCommit] {
            killed_at(args, point);
        }
    }
}

fn killed_at(args: &[&str], point: Kill) {
    let case = format!("{args:?} {point:?}");
    let fx = repo();
    let (_, ws) = start(&fx.path);
    fs::write(ws.join("sub/b"), "one\n").unwrap();
    record(&ws, &["commit", "-m", "one"], 0);
    fs::write(ws.join("a"), "two\n").unwrap();
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let mut args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    if args.last().is_some_and(|a| a == "--hunk") {
        let listed: Value = serde_json::from_str(&ok(&ws, &["commit", "--list-hunks"])).unwrap();
        args.push(listed["hunks"][0]["id"].as_str().unwrap().to_owned());
    }
    let real = super::change::real_git().display().to_string();
    let body = match point {
        Kill::Reading => {
            "case \"$*\" in *' update-index --add'*|*' apply '*) kill -9 $PPID; exit 1;; esac"
                .into()
        }
        Kill::BeforeCommit => {
            "case \"$*\" in *' commit '*) kill -9 $PPID; exit 1;; esac".to_string()
        }
        Kill::AfterCommit => {
            format!("case \"$*\" in *' commit '*) '{real}' \"$@\"; kill -9 $PPID; exit 1;; esac")
        }
    };
    let bin = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .env("PATH", fake_git(bin.path(), &body))
        .stdin(Stdio::null())
        .args(&args)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{case}: not killed: {out:?}");
    assert_eq!(fs::read_to_string(ws.join("a")).unwrap(), "two\n", "{case}");
    // the next writing command repairs
    fs::write(ws.join("f"), "f\n").unwrap();
    ok(&ws, &["add", "f"]);
    let admin = dir_index(&ws);
    for left in [
        "index.lock",
        "stw-commit-pending",
        "stw-commit-index",
        "stw-commit-publish",
    ] {
        assert!(!admin.with_file_name(left).exists(), "{case}: {left}");
    }
    if point == Kill::AfterCommit {
        assert_ne!(git(&ws, &["rev-parse", "HEAD"]), head, "{case}");
        assert_eq!(status(&ws), " A f\n", "{case}");
    } else {
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head, "{case}");
        assert_eq!(status(&ws), " M a\n A f\n", "{case}");
        record(&ws, &["commit", "-m", "again", "a"], 0);
    }
    assert_eq!(git(&ws, &["show", "HEAD:a"]), "two", "{case}");
    assert_eq!(git(&ws, &["show", "HEAD:sub/b"]), "one", "{case}");
}

#[test]
fn a_refused_argument_is_reported_as_json() {
    let (fx, ws) = replaceable();
    for args in [["commit", "../outside"], ["commit", "-F/no/such/file"]] {
        assert_eq!(refused(&ws, &args), "file-required", "{args:?}");
    }
    drop(fx);
}

/// Meant for a disk that ignores case (macOS): there the file keeps one name on disk for both.
#[test]
fn a_rename_that_changes_only_the_case_is_committed_whole() {
    for by_git in [true, false] {
        let fx = repo();
        let (_, ws) = start(&fx.path);
        if by_git {
            git(&ws, &["mv", "a", "A"]);
        } else {
            ok(&ws, &["rm", "a"]);
            fs::write(ws.join("A"), "a\n").unwrap();
            ok(&ws, &["add", "A"]);
        }
        let plan = record(&ws, &["commit", "--dry-run"], 0);
        assert_eq!(plan["items"], serde_json::json!(["A", "a"]), "{by_git}");
        record(&ws, &["commit", "-m", "m"], 0);
        assert_eq!(changed(&ws), "A\tA\nD\ta", "{by_git}");
        assert_eq!(git(&ws, &["show", "HEAD:A"]), "a", "{by_git}");
        assert_eq!(status(&ws), "", "{by_git}");
    }
}

#[test]
fn amend_keeps_the_message_and_writes_nothing_without_a_difference() {
    let fx = repo();
    let (_, ws) = start(&fx.path);
    fs::write(ws.join("a"), "one\n").unwrap();
    record(&ws, &["commit", "-m", "feat: a\n\n# kept\n"], 0);
    let message = git(&ws, &["log", "-1", "--format=%B"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let doc = record(&ws, &["amend"], 0);
    assert_eq!(doc["head"], head, "{doc}");
    assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    fs::write(ws.join("a"), "two\n").unwrap();
    record(&ws, &["amend"], 0);
    assert_ne!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&ws, &["show", "HEAD:a"]), "two");
    assert_eq!(git(&ws, &["log", "-1", "--format=%B"]), message);
}

#[test]
fn a_refused_amend_names_its_own_commands() {
    let (fx, ws) = replaceable();
    fs::write(ws.join("a"), "one\n").unwrap();
    record(&ws, &["commit", "-m", "one"], 0);
    let next = |args: &[&str], code: &str| {
        let doc = record(&ws, args, 2);
        assert_eq!(doc["error"]["code"], code, "{doc}");
        doc["error"]["next"].as_str().unwrap().to_owned()
    };
    let stale = "0".repeat(64);
    let sum = next(&["amend", "--plan-sum", &stale], "plan-changed");
    assert_eq!(sum, "stw amend --dry-run --json");
    let empty = next(&["amend", "-m", ""], "empty-message");
    assert_eq!(empty, "stw amend --help");
    // undoing the only change would leave an empty commit
    fs::write(ws.join("a"), "a\n").unwrap();
    next(&["amend"], "nothing-to-commit");
    let head = git(&ws, &["rev-parse", "HEAD"]);
    git(&fx.path, &["merge", "-q", "--ff-only", &head]);
    next(&["amend", "-m", "again"], "commit-landed");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn an_execute_bit_that_the_repository_ignores_does_not_stop_a_commit() {
    use std::os::unix::fs::PermissionsExt;
    let (_fx, ws) = replaceable();
    git(&ws, &["config", "core.filemode", "false"]);
    fs::write(ws.join("a"), "new\n").unwrap();
    fs::set_permissions(ws.join("a"), fs::Permissions::from_mode(0o755)).unwrap();
    record(&ws, &["commit", "-m", "m"], 0);
    assert!(git(&ws, &["ls-tree", "HEAD", "a"]).starts_with("100644"));
    assert_eq!(git(&ws, &["show", "HEAD:a"]), "new");
    // the bit alone is no change there
    let doc = record(&ws, &["commit", "-m", "m"], 2);
    assert_eq!(doc["error"]["code"], "nothing-to-commit", "{doc}");
}

#[test]
fn a_submodule_counts_by_its_commit_and_can_give_way_to_a_file() {
    let (_fx, ws) = replaceable();
    let module = ws.join("m");
    fs::create_dir(&module).unwrap();
    git(&module, &["init", "-q"]);
    let step = |text: &str| {
        fs::write(module.join("f"), text).unwrap();
        git(&module, &["add", "f"]);
        git(&module, &["commit", "-qm", text]);
    };
    step("one");
    git(&ws, &["add", "m"]);
    git(&ws, &["commit", "-qm", "module"]);
    fs::write(module.join("f"), "uncommitted\n").unwrap();
    let doc = record(&ws, &["commit", "--dry-run"], 2);
    assert_eq!(doc["error"]["code"], "nothing-to-commit", "{doc}");
    step("two");
    record(&ws, &["commit", "-m", "m"], 0);
    assert_eq!(changed(&ws), "M\tm");
    fs::remove_dir_all(&module).unwrap();
    fs::write(&module, "a file\n").unwrap();
    record(&ws, &["commit", "-m", "m"], 0);
    assert_eq!(changed(&ws), "T\tm");
    assert_eq!(status(&ws), "");
}
