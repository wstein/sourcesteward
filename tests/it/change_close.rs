//! `stw change abandon` and `reopen`, in throwaway repositories: every case that could lose work.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json as j, Value};

use super::change::*;
use crate::common::Fx;

/// A fixture whose base ignores `.env`, `build/` and `*.log`.
pub(crate) fn repo() -> Fx {
    let fx = fixture();
    fs::write(fx.path.join(".gitignore"), ".env\nbuild/\n*.log\n").unwrap();
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "ignore"]);
    fx
}

pub(crate) fn put(dir: &Path, file: &str, content: &str) {
    let path = dir.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// Everything a refused command must leave as it was: refs, the files of the workspace and the data
/// stw keeps.
pub(crate) fn snapshot(fx: &Fx, ws: &Path) -> (String, Vec<String>) {
    let refs = git(&fx.path, &["for-each-ref"]);
    let mut names = Default::default();
    files(ws, &mut names);
    files(&fx.path.join(".git/stw"), &mut names);
    files(&fx.path.join(".git/worktrees"), &mut names);
    let content = names
        .into_iter()
        // git refreshes the index when it reads
        .filter(|n: &String| !n.split(' ').next().is_some_and(|p| p.ends_with("/index")))
        .collect();
    (refs, content)
}

fn refused(fx: &Fx, ws: &Path, id: &str, code: &str) -> Value {
    let before = snapshot(fx, ws);
    let doc = json(&fx.path, &["abandon", id], 1);
    assert_eq!(doc["error"]["code"], code, "{doc}");
    assert_eq!(snapshot(fx, ws), before, "{code} changed something");
    assert_eq!(doc["writes"], j!([]));
    doc
}

pub(crate) fn live(fx: &Fx, id: &str) -> bool {
    !git(
        &fx.path,
        &["for-each-ref", &format!("refs/stw/changes/{id}/")],
    )
    .is_empty()
}

fn copy_dir(fx: &Fx, id: &str) -> PathBuf {
    fx.path.join(format!(".git/stw/changes/{id}.ignored"))
}

#[test]
fn abandon_keeps_a_commit_that_was_never_saved_and_reopen_brings_it_back() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    let doc = json(&fx.path, &["abandon", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(doc["workspace_removed"], true);
    assert!(!ws.exists() && !live(&fx, &id));
    assert!(git(&fx.path, &["worktree", "list"]).lines().count() == 1);
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/recovery/{id}/head")]
        ),
        one
    );
    assert_eq!(
        git(&fx.path, &["branch", "--format=%(refname)"]),
        "refs/heads/main"
    );
    git(&fx.path, &["reflog", "expire", "--expire=all", "--all"]);
    git(&fx.path, &["gc", "-q", "--prune=now"]);

    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(doc["status"], "open", "{doc}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
    assert!(live(&fx, &id));
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/recovery/"]), "");
    assert_eq!(json(&fx.path, &[], 0)["findings"], j!([]));
    assert_eq!(lock_files(&fx.path), Vec::<String>::new());
}

#[test]
fn abandon_keeps_every_earlier_head_as_a_predecessor() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    json(&ws, &["save"], 0);
    git(&ws, &["commit", "-q", "--amend", "-m", "two"]);
    json(&fx.path, &["abandon", &id], 0);
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/recovery/{id}/pred/1")]
        ),
        one
    );
    json(&fx.path, &["reopen", &id], 0);
    assert_eq!(reference(&fx, &id, "pred/1"), one);
}

#[test]
fn abandon_refuses_before_it_changes_anything() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    json(&ws, &["save"], 0);
    let admin = fx.path.join(".git/worktrees").join(&id);

    put(&ws, "new", "x");
    refused(&fx, &ws, &id, "uncommitted-work");
    fs::remove_file(ws.join("new")).unwrap();
    put(&ws, "one", "changed");
    refused(&fx, &ws, &id, "uncommitted-work");
    git(&ws, &["checkout", "-q", "one"]);

    put(&admin, "locked", "");
    refused(&fx, &ws, &id, "workspace-locked");
    fs::remove_file(admin.join("locked")).unwrap();

    for marker in ["MERGE_HEAD", "BISECT_LOG"] {
        put(&admin, marker, "x");
        refused(&fx, &ws, &id, "operation-in-progress");
        fs::remove_file(admin.join(marker)).unwrap();
    }

    git(&ws, &["switch", "-qc", "mine"]);
    refused(&fx, &ws, &id, "workspace-on-branch");
    git(&ws, &["switch", "-q", "--detach"]);
    git(&fx.path, &["branch", "-qD", "mine"]);

    for flag in ["--skip-worktree", "--assume-unchanged"] {
        git(&ws, &["update-index", flag, "one"]);
        put(&ws, "one", "hidden");
        refused(&fx, &ws, &id, "index-flags");
        git(&ws, &["update-index", &flag.replace("--", "--no-"), "one"]);
        git(&ws, &["checkout", "-q", "one"]);
    }

    git(&ws, &["config", "extensions.worktreeConfig", "true"]);
    git(
        &ws,
        &["config", "--worktree", "core.sparseCheckout", "true"],
    );
    refused(&fx, &ws, &id, "sparse-checkout");
    git(
        &ws,
        &["config", "--worktree", "--unset", "core.sparseCheckout"],
    );

    put(&ws, "build/sub/.git/HEAD", "x");
    refused(&fx, &ws, &id, "nested-repository");
    fs::remove_dir_all(ws.join("build")).unwrap();

    let mut sleeper = Command::new("sleep")
        .arg("30")
        .current_dir(&ws)
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    if Path::new("/proc").is_dir() {
        refused(&fx, &ws, &id, "process-running");
    }
    sleeper.kill().unwrap();
    sleeper.wait().unwrap();

    let doc = json(&ws, &["abandon", &id], 1);
    assert_eq!(doc["error"]["code"], "caller-in-workspace", "{doc}");

    json(&fx.path, &["abandon", &id], 0);
    let doc = json(&fx.path, &["abandon", &id], 1);
    assert_eq!(doc["error"]["code"], "change-closed", "{doc}");
}

#[test]
fn abandon_refuses_a_submodule_folder_with_files() {
    let fx = repo();
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    git(
        &fx.path,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            "160000",
            &head,
            "lib",
        ],
    );
    git(&fx.path, &["commit", "-qm", "gitlink"]);
    let (id, ws) = start(&fx.path);
    put(&ws, "lib/secret", "x");
    refused(&fx, &ws, &id, "submodule-initialized");
}

#[test]
fn abandon_refuses_a_foreign_marker_and_a_head_ref_moved_outside_stw() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let marker = fx
        .path
        .join(".git/worktrees")
        .join(&id)
        .join("stw-change-marker");
    let own = fs::read_to_string(&marker).unwrap();
    fs::write(&marker, own.replace(&id, "K7M39QW2X4TB")).unwrap();
    refused(&fx, &ws, &id, "workspace-foreign");
    fs::remove_file(&marker).unwrap();
    refused(&fx, &ws, &id, "workspace-foreign");
    fs::write(&marker, own).unwrap();
    let other = git(&fx.path, &["rev-parse", "HEAD~1"]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/head"), &other],
    );
    refused(&fx, &ws, &id, "moved-since");
}

#[test]
fn ignored_files_are_copied_and_come_back() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "TOKEN=1\n");
    put(&ws, "build/bin/tool", "#!/bin/sh\n");
    fs::set_permissions(ws.join("build/bin/tool"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("/etc/hostname", ws.join("build/link")).unwrap();
    let doc = json(&fx.path, &["abandon", &id, "--dry-run"], 0);
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(doc["removed_ignored"], j!([".env", "build/"]));
    assert!(ws.join(".env").is_file() && live(&fx, &id) && !copy_dir(&fx, &id).exists());

    let doc = json(&fx.path, &["abandon", &id], 0);
    assert_eq!(doc["removed_ignored"], j!([".env", "build/"]), "{doc}");
    assert_eq!(doc["not_archived"], j!([]));
    assert!(!ws.exists());
    assert_eq!(
        fs::read_to_string(copy_dir(&fx, &id).join(".env")).unwrap(),
        "TOKEN=1\n"
    );

    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(doc["skipped"], j!([]), "{doc}");
    assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "TOKEN=1\n");
    let mode = fs::metadata(ws.join("build/bin/tool"))
        .unwrap()
        .permissions();
    assert_eq!(mode.mode() & 0o777, 0o755);
    assert_eq!(
        fs::read_link(ws.join("build/link")).unwrap(),
        PathBuf::from("/etc/hostname")
    );
    assert!(!copy_dir(&fx, &id).exists());
}

#[test]
fn a_large_ignored_entry_needs_force_and_is_named() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, "build/big", &"x".repeat(100));
    put(&ws, ".env", "y");
    let limit = |args: &[&str], exit: i32| -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_CHANGE_ARCHIVE_LIMIT", "50")
            .stdin(Stdio::null())
            .arg("change")
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let doc = limit(&["abandon", &id], 1);
    assert_eq!(doc["error"]["code"], "large-ignored", "{doc}");
    assert!(ws.join("build/big").is_file() && !copy_dir(&fx, &id).exists());
    let doc = limit(&["abandon", &id, "--discard-large"], 0);
    assert_eq!(doc["not_archived"], j!(["build/"]), "{doc}");
    assert!(copy_dir(&fx, &id).join(".env").is_file());
    assert!(!copy_dir(&fx, &id).join("build").exists());
}

#[test]
fn a_workspace_deleted_by_hand_still_closes_and_keeps_its_commits() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    fs::remove_dir_all(&ws).unwrap();
    let doc = json(&fx.path, &["abandon", &id], 0);
    assert_eq!(doc["workspace_removed"], false, "{doc}");
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/recovery/{id}/head")]
        ),
        one
    );
    json(&fx.path, &["reopen", &id], 0);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
}

#[test]
fn a_failed_removal_leaves_the_change_open_and_no_copy() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "y");
    let bin = tempfile::tempdir().unwrap();
    let path = fake_git(
        bin.path(),
        r#"case "$*" in *"worktree remove"*) echo no >&2; exit 1;; esac"#,
    );
    let doc = json_with_path(&fx.path, &["abandon", &id], &path, 1);
    assert_eq!(doc["error"]["code"], "worktree-remove-failed", "{doc}");
    assert!(ws.join(".env").is_file() && live(&fx, &id));
    assert!(!copy_dir(&fx, &id).exists());
    assert_eq!(json(&fx.path, &[], 0)["findings"], j!([]));
}

#[test]
fn an_interrupt_during_the_removal_puts_the_workspace_back() {
    for signal in ["INT", "TERM"] {
        let fx = repo();
        let (id, ws) = start(&fx.path);
        let one = commit(&ws, "one", "1\n", "one");
        put(&ws, ".env", "y");
        let bin = tempfile::tempdir().unwrap();
        let path = fake_git_wrapping(
            bin.path(),
            "worktree remove",
            "",
            &format!("kill -{signal} $PPID; sleep 0.2"),
        );
        let doc = json_with_path(&fx.path, &["abandon", &id], &path, 130);
        assert_eq!(doc["error"]["code"], "interrupted", "{doc}");
        assert!(live(&fx, &id));
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
        assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "y");
        assert!(!copy_dir(&fx, &id).exists());
        assert_eq!(json(&fx.path, &[], 0)["findings"], j!([]));
    }
}

#[test]
fn a_killed_removal_can_be_finished_and_deletes_nothing_more() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    put(&ws, ".env", "y");
    let bin = tempfile::tempdir().unwrap();
    // a removal that got halfway, then stw is killed
    let path = fake_git(
        bin.path(),
        &format!(
            "case \"$*\" in *\"worktree remove\"*) rm '{}' '{}'; kill -9 $PPID; exit 1;; esac",
            ws.join("one").display(),
            ws.join(".env").display()
        ),
    );
    let out = run_with_path(&fx.path, &["abandon", &id], &path);
    assert!(!out.status.success(), "{out:?}");
    assert!(live(&fx, &id));
    put(&ws, "written-after", "keep me");
    let doc = json(&fx.path, &["abandon", &id], 0);
    let aside = PathBuf::from(text(&doc["leftover"]));
    assert_eq!(
        fs::read_to_string(aside.join("written-after")).unwrap(),
        "keep me"
    );
    assert!(!live(&fx, &id));
    // the copy of the killed run is kept
    assert_eq!(
        fs::read_to_string(copy_dir(&fx, &id).join(".env")).unwrap(),
        "y"
    );
    json(&fx.path, &["reopen", &id], 0);
    assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "y");
}

#[test]
fn a_copy_of_another_run_is_added_to_and_never_deleted() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&copy_dir(&fx, &id), "earlier.log", "old");
    put(&copy_dir(&fx, &id), ".env", "older");
    put(&ws, ".env", "new");
    let bin = tempfile::tempdir().unwrap();
    let path = fake_git(
        bin.path(),
        r#"case "$*" in *"worktree remove"*) echo no >&2; exit 1;; esac"#,
    );
    json_with_path(&fx.path, &["abandon", &id], &path, 1);
    assert_eq!(
        fs::read_to_string(copy_dir(&fx, &id).join("earlier.log")).unwrap(),
        "old"
    );
    json(&fx.path, &["abandon", &id], 0);
    let read = |name: &str| fs::read_to_string(copy_dir(&fx, &id).join(name)).unwrap();
    assert_eq!(read("earlier.log"), "old");
    assert_eq!(read(".env"), "new");
    // what stood under the same name is moved aside, not lost
    let mut all = Default::default();
    files(&fx.path.join(".git/stw/changes"), &mut all);
    assert!(all
        .iter()
        .any(|f: &String| f.contains(".replaced-") && f.ends_with(&format!("{:?}", b"older"))));
}

#[test]
fn a_commit_made_while_the_files_are_copied_stops_the_close() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "y");
    let bin = tempfile::tempdir().unwrap();
    let git_bin = real_git();
    let path = fake_git_wrapping(
        bin.path(),
        "ls-files --others --ignored",
        "",
        &format!(
            "'{}' -C '{}' -c core.hooksPath=/dev/null commit -q --allow-empty -m late >&2",
            git_bin.display(),
            ws.display()
        ),
    );
    let doc = json_with_path(&fx.path, &["abandon", &id], &path, 1);
    assert_eq!(doc["error"]["code"], "moved-since", "{doc}");
    assert!(ws.join(".env").is_file() && live(&fx, &id));
    assert!(!copy_dir(&fx, &id).exists());
}

#[test]
fn a_killed_copy_is_a_finding() {
    let fx = repo();
    let (id, _) = start(&fx.path);
    put(
        &fx.path
            .join(format!(".git/stw/changes/{id}.ignored.99.tmp")),
        ".env",
        "y",
    );
    let doc = json(&fx.path, &[], 0);
    assert_eq!(doc["findings"][0]["code"], "stale-temp-archive", "{doc}");
}

#[test]
fn reopen_refuses_an_open_change_and_an_occupied_path() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let doc = json(&fx.path, &["reopen", &id], 1);
    assert_eq!(doc["error"]["code"], "not-closed", "{doc}");
    json(&fx.path, &["abandon", &id], 0);
    put(&ws, "mine", "x");
    let doc = json(&fx.path, &["reopen", &id], 1);
    assert_eq!(doc["error"]["code"], "workspace-exists", "{doc}");
    assert_eq!(fs::read_to_string(ws.join("mine")).unwrap(), "x");
}

#[test]
fn reopen_writes_nothing_through_a_link_and_keeps_the_copy() {
    let fx = repo();
    let outside = tempfile::tempdir().unwrap();
    let (id, ws) = start(&fx.path);
    // the base of the change has a link where the copy has a folder
    std::os::unix::fs::symlink(outside.path(), ws.join("out")).unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-qm", "link"]);
    put(&copy_dir(&fx, &id), "out/secret.log", "s");
    json(&fx.path, &["abandon", &id], 0);
    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(doc["skipped"], j!(["out/secret.log"]), "{doc}");
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    let kept = PathBuf::from(text(&doc["copy"]));
    assert_eq!(
        fs::read_to_string(kept.join("out/secret.log")).unwrap(),
        "s"
    );
    assert!(!copy_dir(&fx, &id).exists());
}

#[test]
fn a_failed_or_interrupted_reopen_leaves_the_change_closed() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "y");
    json(&fx.path, &["abandon", &id], 0);
    let bin = tempfile::tempdir().unwrap();
    for (after, exit) in [("code=1", 1), ("kill -INT $PPID; sleep 0.2", 130)] {
        let path = fake_git_wrapping(bin.path(), "worktree add", "", after);
        json_with_path(&fx.path, &["reopen", &id], &path, exit);
        assert!(!ws.exists() && !live(&fx, &id), "{after}");
        assert!(copy_dir(&fx, &id).join(".env").is_file());
        assert_eq!(git(&fx.path, &["worktree", "list"]).lines().count(), 1);
    }
    json(&fx.path, &["reopen", &id], 0);
}

#[test]
fn a_rollback_writes_over_nothing_and_keeps_the_copy_when_it_cannot_finish() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "old");
    let bin = tempfile::tempdir().unwrap();
    // the removal fails, and the file has changed meanwhile
    let path = fake_git(
        bin.path(),
        &format!(
            r#"case "$*" in *"worktree remove"*) printf new > '{}/.env'; exit 1;; esac"#,
            ws.display()
        ),
    );
    json_with_path(&fx.path, &["abandon", &id], &path, 1);
    assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "new");

    // the removal fails halfway and the workspace cannot be added again
    let path = fake_git(
        bin.path(),
        &format!(
            r#"case "$*" in *"worktree remove"*) rm -r '{}'; exit 1;; *"worktree add"*) exit 1;; esac"#,
            ws.display()
        ),
    );
    json_with_path(&fx.path, &["abandon", &id], &path, 1);
    assert_eq!(
        fs::read_to_string(copy_dir(&fx, &id).join(".env")).unwrap(),
        "new"
    );
    assert!(live(&fx, &id));
}
