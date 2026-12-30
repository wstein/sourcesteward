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

/// Everything a refused command must leave as it was: refs, the files of the worktree and the data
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
    let doc = json(&fx.path, &["abandon", id], 2);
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

/// The folders of the trash that belong to `id`.
fn trashed(fx: &Fx, id: &str) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(real(&fx.path).join(".worktrees/.trash"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(&format!("{id}-")))
        })
        .collect();
    found.sort();
    found
}

fn worktrees(fx: &Fx) -> usize {
    git(&fx.path, &["worktree", "list"]).lines().count()
}

#[test]
fn abandon_keeps_a_commit_that_was_never_saved_and_reopen_brings_it_back() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    let doc = json(&fx.path, &["abandon", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["worktree_removed"],
        true
    );
    assert!(!ws.exists() && !live(&fx, &id));
    // the worktree is in the trash and git knows it there
    let moved = trashed(&fx, &id);
    assert_eq!(moved.len(), 1, "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["trash"],
        j!(moved[0].display().to_string())
    );
    assert_eq!(git(&moved[0], &["rev-parse", "HEAD"]), one);
    assert_eq!(worktrees(&fx), 2);
    assert!(git(&fx.path, &["worktree", "list"]).contains(".worktrees/.trash/"));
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["status"], "open",
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["from"], "trash",
        "{doc}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
    assert!(trashed(&fx, &id).is_empty());
    assert_eq!(worktrees(&fx), 2);
    assert!(live(&fx, &id));
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/recovery/"]), "");
    assert_eq!(json(&fx.path, &[], 0)["notices"], j!([]));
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
    refused(&fx, &ws, &id, "worktree-locked");
    fs::remove_file(admin.join("locked")).unwrap();

    for marker in ["MERGE_HEAD", "BISECT_LOG"] {
        put(&admin, marker, "x");
        refused(&fx, &ws, &id, "operation-in-progress");
        fs::remove_file(admin.join(marker)).unwrap();
    }

    git(&ws, &["switch", "-qc", "mine"]);
    refused(&fx, &ws, &id, "worktree-on-branch");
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

    let doc = json(&ws, &["abandon", &id], 2);
    assert_eq!(doc["error"]["code"], "caller-in-worktree", "{doc}");

    json(&fx.path, &["abandon", &id], 0);
    let doc = json(&fx.path, &["abandon", &id], 2);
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
    refused(&fx, &ws, &id, "worktree-foreign");
    fs::remove_file(&marker).unwrap();
    refused(&fx, &ws, &id, "worktree-foreign");
    fs::write(&marker, own).unwrap();
    let other = git(&fx.path, &["rev-parse", "HEAD~1"]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/head"), &other],
    );
    refused(&fx, &ws, &id, "moved-since");
}

#[test]
fn ignored_files_move_with_the_worktree_and_come_back_without_a_copy() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "TOKEN=1\n");
    put(&ws, "build/bin/tool", "#!/bin/sh\n");
    fs::set_permissions(ws.join("build/bin/tool"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("/etc/hostname", ws.join("build/link")).unwrap();
    let doc = json(&fx.path, &["abandon", &id, "--dry-run"], 0);
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert!(doc["data"]["items"][0]["changes"][0]["trash"]
        .as_str()
        .unwrap()
        .contains(".worktrees/.trash/"));
    assert!(ws.join(".env").is_file() && live(&fx, &id) && trashed(&fx, &id).is_empty());

    let doc = json(&fx.path, &["abandon", &id], 0);
    assert!(doc.get("removed_ignored").is_none() && doc.get("not_archived").is_none());
    assert!(!ws.exists());
    let moved = trashed(&fx, &id).remove(0);
    assert_eq!(fs::read_to_string(moved.join(".env")).unwrap(), "TOKEN=1\n");
    // nothing was copied
    assert!(!copy_dir(&fx, &id).exists());

    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["skipped"],
        j!([]),
        "{doc}"
    );
    assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "TOKEN=1\n");
    let mode = fs::metadata(ws.join("build/bin/tool"))
        .unwrap()
        .permissions();
    assert_eq!(mode.mode() & 0o777, 0o755);
    assert_eq!(
        fs::read_link(ws.join("build/link")).unwrap(),
        PathBuf::from("/etc/hostname")
    );
    assert!(!moved.exists() && !copy_dir(&fx, &id).exists());
}

#[test]
fn a_large_ignored_entry_moves_like_any_other_and_force_is_gone() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, "build/big", &"x".repeat(100));
    // the size limit of older versions is not read any more
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_CHANGE_ARCHIVE_LIMIT", "50")
            .stdin(Stdio::null())
            .arg("change")
            .args(args)
            .arg("--json")
            .output()
            .unwrap()
    };
    let out = run(&["abandon", &id, "--force"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(ws.join("build/big").is_file() && live(&fx, &id));
    let out = run(&["abandon", &id]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["outcome"], "done", "{doc}");
    let moved = trashed(&fx, &id).remove(0);
    assert_eq!(fs::read(moved.join("build/big")).unwrap().len(), 100);
    json(&fx.path, &["reopen", &id], 0);
    assert_eq!(fs::read(ws.join("build/big")).unwrap().len(), 100);
}

#[test]
fn an_ignored_folder_with_a_repository_inside_moves_too() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, "build/sub/.git/HEAD", "ref: refs/heads/x\n");
    json(&fx.path, &["abandon", &id], 0);
    let moved = trashed(&fx, &id).remove(0);
    assert!(moved.join("build/sub/.git/HEAD").is_file());
}

#[test]
fn a_worktree_deleted_by_hand_still_closes_and_keeps_its_commits() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    fs::remove_dir_all(&ws).unwrap();
    let doc = json(&fx.path, &["abandon", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["worktree_removed"], false,
        "{doc}"
    );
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
fn a_failed_move_leaves_the_change_open_and_nothing_in_the_trash() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "y");
    let bin = crate::common::tempdir();
    let path = fake_git(
        bin.path(),
        r#"case "$*" in *"worktree move"*) echo no >&2; exit 1;; esac"#,
    );
    let doc = json_with_path(&fx.path, &["abandon", &id], &path, 1);
    assert_eq!(doc["error"]["code"], "worktree-move-failed", "{doc}");
    assert!(ws.join(".env").is_file() && live(&fx, &id));
    assert!(trashed(&fx, &id).is_empty());
    assert_eq!(json(&fx.path, &[], 0)["notices"], j!([]));
}

#[test]
fn an_interrupt_after_the_move_puts_the_worktree_back() {
    for signal in ["INT", "TERM"] {
        let fx = repo();
        let (id, ws) = start(&fx.path);
        let one = commit(&ws, "one", "1\n", "one");
        put(&ws, ".env", "y");
        let bin = crate::common::tempdir();
        let path = fake_git_wrapping(
            bin.path(),
            "worktree move",
            "",
            &format!("kill -{signal} $PPID; sleep 0.2"),
        );
        let doc = json_with_path(&fx.path, &["abandon", &id], &path, 130);
        assert_eq!(doc["error"]["code"], "interrupted", "{doc}");
        assert!(live(&fx, &id));
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
        assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "y");
        assert!(trashed(&fx, &id).is_empty());
        assert_eq!(worktrees(&fx), 2);
        assert_eq!(json(&fx.path, &[], 0)["notices"], j!([]));
    }
}

#[test]
fn a_run_killed_after_the_move_is_finished_by_abandon_and_reopen_finds_the_trash() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    put(&ws, ".env", "y");
    let bin = crate::common::tempdir();
    let path = fake_git_wrapping(bin.path(), "worktree move", "", "kill -KILL $PPID");
    run_with_path(&fx.path, &["abandon", &id], &path);
    assert!(!ws.exists() && live(&fx, &id));
    assert_eq!(trashed(&fx, &id).len(), 1);
    // an older entry of the same id: the record names no folder, so the newest one is taken
    git(
        &fx.path,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &format!(".worktrees/.trash/{id}-20200101T000000Z"),
            "HEAD",
        ],
    );
    let doc = json(&fx.path, &["abandon", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["worktree_removed"], false,
        "{doc}"
    );
    assert_eq!(trashed(&fx, &id).len(), 2);
    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["from"], "trash",
        "{doc}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
    assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "y");
}

#[test]
fn a_commit_made_after_the_checks_stops_the_close() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "y");
    let bin = crate::common::tempdir();
    let git_bin = real_git();
    // `status` is the last read of the checks; a commit lands right after it, before the move
    let path = fake_git_wrapping(
        bin.path(),
        "status --porcelain",
        "",
        &format!(
            "cd '{}'; '{}' -C '{}' -c core.hooksPath=/dev/null -c gc.auto=0 -c maintenance.auto=false commit -q --allow-empty -m late >&2",
            fx.path.display(),
            git_bin.display(),
            ws.display()
        ),
    );
    let doc = json_with_path(&fx.path, &["abandon", &id], &path, 2);
    assert_eq!(doc["error"]["code"], "moved-since", "{doc}");
    assert!(ws.join(".env").is_file() && live(&fx, &id));
    assert!(trashed(&fx, &id).is_empty());
}

#[test]
fn a_dry_run_creates_nothing_and_reopen_takes_the_folder_the_record_names() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    json(&fx.path, &["abandon", &id, "--dry-run"], 0);
    assert!(!fx.path.join(".worktrees/.trash").exists());
    json(&fx.path, &["abandon", &id], 0);
    // a newer name that is not the worktree of this Change
    git(
        &fx.path,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &format!(".worktrees/.trash/{id}-29990101T000000Z"),
            "HEAD",
        ],
    );
    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["from"], "trash",
        "{doc}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
}

#[test]
fn the_trash_name_has_the_id_and_a_utc_date_and_reopen_takes_the_newest() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    json(&ws, &["save"], 0);
    // an older entry of the same change
    git(
        &fx.path,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            &format!(".worktrees/.trash/{id}-20200101T000000Z"),
            "HEAD",
        ],
    );
    let doc = json(&fx.path, &["abandon", &id], 0);
    let trash = text(&doc["data"]["items"][0]["changes"][0]["trash"]);
    let name = Path::new(&trash)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let stamp = name.strip_prefix(&format!("{id}-")).unwrap();
    assert!(
        stamp.len() == 16
            && stamp.ends_with('Z')
            && stamp.as_bytes()[8] == b'T'
            && stamp[..8].bytes().all(|c| c.is_ascii_digit()),
        "{name}"
    );
    assert!(stamp > "20200101T000000Z");
    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["trash"],
        j!(trash),
        "{doc}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
    // the older entry stays
    assert_eq!(trashed(&fx, &id).len(), 1);
}

#[test]
fn a_folder_with_the_name_of_the_second_is_never_overwritten() {
    let fx = repo();
    let (id, _) = start(&fx.path);
    // plain folders under every name that this second and the next ones could give
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let mut taken = Vec::new();
    for secs in now - 1..now + 8 {
        let stamp = stw::lint_pr_cmd::rfc3339_utc(secs).replace(['-', ':'], "");
        let dir = fx.path.join(format!(".worktrees/.trash/{id}-{stamp}"));
        put(&dir, "mine", "x");
        taken.push(dir);
    }
    let doc = json(&fx.path, &["abandon", &id], 0);
    let trash = PathBuf::from(text(&doc["data"]["items"][0]["changes"][0]["trash"]));
    assert!(!taken.contains(&trash), "{trash:?}");
    assert!(trash.display().to_string().ends_with("-1"), "{trash:?}");
    assert!(taken.iter().all(|d| d.join("mine").is_file()));
}

#[test]
fn reopen_says_trash_missing_and_fresh_makes_a_clean_worktree() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    put(&ws, ".env", "y");
    let moved = trashed_after_abandon(&fx, &id);
    git(
        &fx.path,
        &[
            "worktree",
            "remove",
            "--force",
            &moved.display().to_string(),
        ],
    );
    let doc = json(&fx.path, &["reopen", &id], 2);
    assert_eq!(doc["error"]["code"], "trash-missing", "{doc}");
    assert!(doc["error"]["next"][0]["command"]
        .as_str()
        .unwrap()
        .contains("--fresh"));
    assert!(!ws.exists() && !live(&fx, &id));
    let doc = json(&fx.path, &["reopen", &id, "--fresh"], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["from"], "fresh",
        "{doc}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
    assert!(!ws.join(".env").exists() && live(&fx, &id));
}

fn trashed_after_abandon(fx: &Fx, id: &str) -> PathBuf {
    json(&fx.path, &["abandon", id], 0);
    trashed(fx, id).remove(0)
}

#[test]
fn reopen_refuses_a_trash_folder_that_is_not_the_worktree_stw_moved() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let moved = trashed_after_abandon(&fx, &id);
    fs::remove_file(moved.join(".git")).unwrap();
    let doc = json(&fx.path, &["reopen", &id], 2);
    assert_eq!(doc["error"]["code"], "trash-foreign", "{doc}");
    assert!(moved.is_dir() && !ws.exists() && !live(&fx, &id));
}

#[test]
fn a_closing_of_an_older_version_is_restored_from_its_ignored_copy() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&copy_dir(&fx, &id), ".env", "from the copy");
    // no worktree to move: the closing of an older version had removed it
    fs::remove_dir_all(&ws).unwrap();
    json(&fx.path, &["abandon", &id], 0);
    assert!(trashed(&fx, &id).is_empty());
    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["from"], "ignored-copy",
        "{doc}"
    );
    assert_eq!(
        fs::read_to_string(ws.join(".env")).unwrap(),
        "from the copy"
    );
    assert!(!copy_dir(&fx, &id).exists());
}

#[test]
fn reopen_refuses_an_open_change_and_an_occupied_path() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let doc = json(&fx.path, &["reopen", &id], 2);
    assert_eq!(doc["error"]["code"], "not-closed", "{doc}");
    json(&fx.path, &["abandon", &id], 0);
    put(&ws, "mine", "x");
    let doc = json(&fx.path, &["reopen", &id], 2);
    assert_eq!(doc["error"]["code"], "worktree-exists", "{doc}");
    assert_eq!(fs::read_to_string(ws.join("mine")).unwrap(), "x");
}

#[test]
fn reopen_writes_nothing_through_a_link_and_keeps_the_copy() {
    let fx = repo();
    let outside = crate::common::tempdir();
    let (id, ws) = start(&fx.path);
    // the base of the change has a link where the copy has a folder
    std::os::unix::fs::symlink(outside.path(), ws.join("out")).unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-qm", "link"]);
    put(&copy_dir(&fx, &id), "out/secret.log", "s");
    fs::remove_dir_all(&ws).unwrap();
    json(&fx.path, &["abandon", &id], 0);
    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["skipped"],
        j!(["out/secret.log"]),
        "{doc}"
    );
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    let kept = PathBuf::from(text(&doc["data"]["items"][0]["changes"][0]["copy"]));
    assert_eq!(
        fs::read_to_string(kept.join("out/secret.log")).unwrap(),
        "s"
    );
    assert!(!copy_dir(&fx, &id).exists());
}

#[test]
fn a_failed_or_interrupted_reopen_leaves_the_change_closed_and_the_worktree_in_the_trash() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "y");
    let moved = trashed_after_abandon(&fx, &id);
    let bin = crate::common::tempdir();
    for (after, exit) in [("code=1", 1), ("kill -INT $PPID; sleep 0.2", 130)] {
        let path = fake_git_wrapping(bin.path(), "worktree move", "", after);
        json_with_path(&fx.path, &["reopen", &id], &path, exit);
        assert!(!ws.exists() && !live(&fx, &id), "{after}");
        assert_eq!(trashed(&fx, &id), vec![moved.clone()], "{after}");
        assert_eq!(fs::read_to_string(moved.join(".env")).unwrap(), "y");
        assert_eq!(worktrees(&fx), 2);
    }
    json(&fx.path, &["reopen", &id], 0);
    assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "y");
}

#[test]
fn a_reopen_killed_after_the_move_goes_on() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    put(&ws, ".env", "y");
    trashed_after_abandon(&fx, &id);
    let bin = crate::common::tempdir();
    let path = fake_git_wrapping(bin.path(), "worktree move", "", "kill -KILL $PPID");
    run_with_path(&fx.path, &["reopen", &id], &path);
    assert!(ws.is_dir() && !live(&fx, &id));
    let findings = json(&fx.path, &[], 0)["notices"].to_string();
    assert!(
        findings.contains(&format!("stw change reopen {id}")),
        "{findings}"
    );
    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["from"], "unfinished-reopen",
        "{doc}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
    assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "y");
    assert!(live(&fx, &id) && trashed(&fx, &id).is_empty());
    assert_eq!(json(&fx.path, &[], 0)["notices"], j!([]));
}

#[test]
fn a_named_entry_that_is_gone_is_trash_missing_and_never_another_one() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    json(&fx.path, &["abandon", &id], 0);
    // the first closing's folder ends up with an old date
    let first = trashed(&fx, &id).remove(0);
    let old = fx
        .path
        .join(format!(".worktrees/.trash/{id}-20200101T000000Z"));
    git(
        &fx.path,
        &[
            "worktree",
            "move",
            &first.display().to_string(),
            &old.display().to_string(),
        ],
    );
    json(&fx.path, &["reopen", &id, "--fresh"], 0);
    let newer = commit(&ws, "newer", "n\n", "newer");
    let doc = json(&fx.path, &["abandon", &id], 0);
    // the folder that the record names is deleted by hand
    let named = text(&doc["data"]["items"][0]["changes"][0]["trash"]);
    git(&fx.path, &["worktree", "remove", "--force", &named]);
    let doc = json(&fx.path, &["reopen", &id], 2);
    assert_eq!(doc["error"]["code"], "trash-missing", "{doc}");
    assert!(doc["error"]["next"][0]["command"]
        .as_str()
        .unwrap()
        .contains("--fresh"));
    // the older entry of the id is untouched and its old head did not come back
    assert!(old.is_dir() && !ws.exists() && !live(&fx, &id));
    let doc = json(&fx.path, &["reopen", &id, "--fresh"], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["from"], "fresh",
        "{doc}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), newer);
}

/// The `closed` facts of a record, newest last.
fn closed_facts(fx: &Fx, id: &str) -> Vec<Value> {
    let blob = git(
        &fx.path,
        &["cat-file", "blob", &format!("refs/stw/recovery/{id}/meta")],
    );
    let record: Value = serde_json::from_str(&blob).unwrap();
    record["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["k"] == "closed")
        .cloned()
        .collect()
}

#[test]
fn abandon_records_the_reason_and_show_and_list_print_it() {
    let fx = repo();
    let (id, _ws) = start(&fx.path);
    let doc = json(
        &fx.path,
        &["abandon", &id, "--reason", "  superseded by #12  "],
        0,
    );
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(closed_facts(&fx, &id)[0]["reason"], "superseded by #12");
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["closed_reason"], "superseded by #12",
        "{shown}"
    );
    let history = shown["data"]["change"]["history"].as_array().unwrap();
    assert!(history
        .iter()
        .any(|f| f["kind"] == "status" && f["value"] == "abandoned"));
    let out = stw(&fx.path, &["show", &id]);
    let out = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.contains("reason") && out.contains("superseded by #12"),
        "{out}"
    );
    let listed = json(&fx.path, &["--all"], 0);
    assert_eq!(
        listed["data"]["items"][0]["closed_reason"], "superseded by #12",
        "{listed}"
    );
}

#[test]
fn abandon_without_a_reason_or_with_a_blank_one_records_none() {
    let fx = repo();
    for reason in [None, Some(""), Some("   "), Some("\u{200B} \u{FEFF}")] {
        let (id, _ws) = start(&fx.path);
        let mut args = vec!["abandon", id.as_str()];
        if let Some(reason) = reason {
            args.extend(["--reason", reason]);
        }
        json(&fx.path, &args, 0);
        assert!(
            closed_facts(&fx, &id)[0].get("reason").is_none(),
            "{reason:?}"
        );
        let shown = json(&fx.path, &["show", &id], 0);
        assert_eq!(
            shown["data"]["change"]["closed_reason"],
            Value::Null,
            "{reason:?}"
        );
        let out = stw(&fx.path, &["show", &id]);
        assert!(
            !String::from_utf8_lossy(&out.stdout).contains("reason"),
            "{reason:?}"
        );
    }
}

#[test]
fn abandon_refuses_a_reason_that_is_too_long_or_has_a_control_character() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let long = "x".repeat(241);
    let before = snapshot(&fx, &ws);
    for reason in [long.as_str(), "two\nlines", "tab\there", "bell\u{7}"] {
        let doc = json(&fx.path, &["abandon", &id, "--reason", reason], 2);
        assert_eq!(doc["error"]["code"], "bad-reason", "{reason:?}: {doc}");
        assert_eq!(snapshot(&fx, &ws), before, "{reason:?}");
    }
    assert!(ws.exists() && live(&fx, &id));
    // the limit itself is allowed, counted in characters
    let edge = "\u{e4}".repeat(240);
    json(&fx.path, &["abandon", &id, "--reason", &edge], 0);
    assert_eq!(closed_facts(&fx, &id)[0]["reason"], j!(edge));
}

#[test]
fn start_text_escapes_invisible_name_characters() {
    let fx = repo();
    let name = "work\u{200b}\u{2066} title";
    let out = stw(&fx.path, &["start", "--name", name]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("work\\u{200b}\\u{2066} title"), "{text:?}");
    assert!(!text.contains(['\u{200b}', '\u{2066}']), "{text:?}");
    let named = json(&fx.path, &["start", "--name", name], 0);
    assert_eq!(named["change"]["name"], name);
}

#[test]
fn abandon_preview_escapes_invisible_reason_characters() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let reason = "closed\u{200b}\u{2069} reason";
    let before = snapshot(&fx, &ws);
    let out = stw(&fx.path, &["abandon", &id, "--reason", reason, "--dry-run"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("closed\\u{200b}\\u{2069} reason"), "{text:?}");
    assert!(!text.contains(['\u{200b}', '\u{2069}']), "{text:?}");
    let preview = json(
        &fx.path,
        &["abandon", &id, "--reason", reason, "--dry-run"],
        0,
    );
    assert_eq!(preview["data"]["items"][0]["changes"][0]["reason"], reason);
    assert_eq!(snapshot(&fx, &ws), before);
}

#[test]
fn change_display_escapes_invisible_name_and_reason_characters() {
    let fx = repo();
    let named = json(&fx.path, &["start", "--name", "work\u{2066} title"], 0);
    let id = named["change"]["id"].as_str().unwrap();
    let reason = "closed\u{2069} reason";
    json(&fx.path, &["abandon", id, "--reason", reason], 0);
    let doc = json(&fx.path, &["show", id], 0);
    assert_eq!(doc["data"]["change"]["title"], "work\u{2066} title");
    assert_eq!(doc["data"]["change"]["closed_reason"], reason);
    let out = stw(&fx.path, &["show", id]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("work\\u{2066} title"), "{text}");
    assert!(text.contains("closed\\u{2069} reason"), "{text}");
    assert!(!text.contains(['\u{2066}', '\u{2069}']), "{text:?}");
    let out = stw(&fx.path, &["--all"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("work\\u{2066} title"), "{text}");
    assert!(!text.contains('\u{2066}'), "{text:?}");
}

#[test]
fn the_readers_use_the_paper_name_and_record_every_status_transition_once() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let sample: Value =
        serde_json::from_str(include_str!("../../../crates/stw-model/tests/change.json")).unwrap();
    let expected = &sample["data"]["change"]["history"][0];
    json(
        &fx.path,
        &["set", &id, "--name", expected["value"].as_str().unwrap()],
        0,
    );
    commit(&ws, "one", "one\n", "Work one");
    json(&ws, &["save", &id], 0);
    json(&fx.path, &["abandon", &id, "--reason", "not needed"], 0);
    json(&fx.path, &["reopen", &id], 0);
    json(&fx.path, &["land", &id], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    let history = shown["data"]["change"]["history"].as_array().unwrap();
    let states = history
        .iter()
        .filter(|f| f["kind"] == "status")
        .map(|fact| fact["value"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        states,
        ["open", "abandoned", "open", "landed"],
        "{history:?}"
    );
    assert!(history
        .iter()
        .all(|fact| !matches!(fact["kind"].as_str(), Some("closed" | "restored"))));
    let title = history
        .iter()
        .find(|f| f["value"] == expected["value"])
        .unwrap();
    assert_eq!(title["kind"], expected["kind"]);
}

#[test]
fn abandon_dry_run_writes_no_reason_and_reopen_keeps_it_in_the_history() {
    let fx = repo();
    let (id, _ws) = start(&fx.path);
    let doc = json(
        &fx.path,
        &["abandon", &id, "--reason", "dead end", "--dry-run"],
        0,
    );
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert!(live(&fx, &id));
    json(&fx.path, &["abandon", &id, "--reason", "dead end"], 0);
    assert_eq!(closed_facts(&fx, &id)[0]["reason"], "dead end");
    json(&fx.path, &["reopen", &id], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["status"], "open", "{shown}");
    assert_eq!(
        shown["data"]["change"]["closed_reason"],
        Value::Null,
        "{shown}"
    );
    let history = shown["data"]["change"]["history"].as_array().unwrap();
    assert!(history
        .iter()
        .any(|f| f["kind"] == "status" && f["value"] == "abandoned"));
    // closing again without a reason shows none, not the old one
    json(&fx.path, &["abandon", &id], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["closed_reason"],
        Value::Null,
        "{shown}"
    );
}

#[test]
fn a_record_closed_before_reasons_existed_stays_readable() {
    let fx = repo();
    let (id, _ws) = start(&fx.path);
    json(&fx.path, &["abandon", &id], 0);
    // the closed fact of every older version has no `reason` key
    assert!(closed_facts(&fx, &id)[0].get("reason").is_none());
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["status"], "abandoned", "{shown}");
    assert_eq!(shown["data"]["change"]["closed_reason"], Value::Null);
    assert_eq!(json(&fx.path, &["--all"], 0)["notices"], j!([]));
}

#[test]
fn abandon_with_discard_moves_unsaved_work_to_the_trash_and_reopen_brings_it_back() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, "committed", "c\n");
    git(&ws, &["add", "committed"]);
    git(&ws, &["commit", "-qm", "never saved"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    put(&ws, "a", "changed\n");
    put(&ws, "staged", "s\n");
    git(&ws, &["add", "staged"]);
    put(&ws, "untracked", "u\n");
    put(&fx.path, ".git/info/exclude", "ignored\n.worktrees/\n");
    put(&ws, "ignored", "i\n");
    let status = git(&ws, &["status", "--porcelain"]);

    refused(&fx, &ws, &id, "uncommitted-work");

    let before = snapshot(&fx, &ws);
    let plan = json(&fx.path, &["abandon", &id, "--discard", "--dry-run"], 0);
    assert_eq!(plan["outcome"], "planned", "{plan}");
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["uncommitted"]
            .as_array()
            .unwrap()
            .len(),
        3,
        "{plan}"
    );
    assert_eq!(snapshot(&fx, &ws), before, "a dry run writes nothing");

    let out = stw(&fx.path, &["abandon", &id, "--discard"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let trash = trashed(&fx, &id);
    assert_eq!(trash.len(), 1, "{text}");
    for part in ["untracked", "staged", "reopen", trash[0].to_str().unwrap()] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!ws.exists() && !live(&fx, &id));
    for (file, body) in [
        ("a", "changed\n"),
        ("staged", "s\n"),
        ("untracked", "u\n"),
        ("ignored", "i\n"),
    ] {
        assert_eq!(
            std::fs::read_to_string(trash[0].join(file)).unwrap(),
            body,
            "{file}"
        );
    }

    json(&fx.path, &["reopen", &id], 0);
    assert_eq!(git(&ws, &["status", "--porcelain"]), status);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn only_the_owner_abandons_with_discard_and_the_output_names_one_period() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, "untracked", "u\n");
    let run = |agent: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_AGENT", agent)
            .args(args)
            .output()
            .unwrap()
    };
    assert!(run("alpha", &["claim", "--steal", &id]).status.success());
    let before = snapshot(&fx, &ws);
    let out = run("beta", &["change", "abandon", &id, "--discard", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "claimed-by-other", "{doc}");
    assert_eq!(snapshot(&fx, &ws), before);
    let out = run("alpha", &["change", "abandon", &id, "--discard"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("30 days") && text.contains("purge --apply"),
        "{text}"
    );
    assert!(!text.contains("14 days"), "{text}");
}

#[test]
fn abandon_preview_shows_the_reason_without_recording_it() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let args = [
        "abandon",
        &id,
        "--reason",
        "finished experiment",
        "--dry-run",
    ];
    let doc = json(&fx.path, &args, 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["reason"], "finished experiment",
        "{doc}"
    );
    assert_eq!(doc["writes"], j!([]), "{doc}");
    let out = stw(&fx.path, &args);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("reason: finished experiment"));
    assert!(live(&fx, &id));
    assert!(ws.is_dir());
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["closed_reason"],
        Value::Null,
        "{shown}"
    );
}

#[test]
fn reopen_never_uses_an_older_abandonment_after_landing() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, ".env", "abandoned");
    let abandoned = json(&fx.path, &["abandon", &id], 0);
    json(&fx.path, &["reopen", &id, "--fresh"], 0);
    let landed = commit(&ws, "new", "saved", "new");
    json(&ws, &["save", &id], 0);
    json(&ws, &["land", &id], 0);
    let refused = json(&fx.path, &["reopen", &id, "--fresh"], 2);
    assert_eq!(refused["error"]["code"], "worktree-exists");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), landed);
    fs::remove_dir_all(&ws).unwrap();
    let back = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(
        back["data"]["items"][0]["changes"][0]["from"], "fresh",
        "{back}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), landed);
    assert!(!ws.join(".env").exists());
    assert!(Path::new(
        abandoned["data"]["items"][0]["changes"][0]["trash"]
            .as_str()
            .unwrap()
    )
    .join(".env")
    .exists());
}

#[test]
fn caller_in_worktree_recovery_quotes_repository_with_spaces() {
    let mut fx = repo();
    let spaced = fx.path.with_file_name("main repo");
    fs::rename(&fx.path, &spaced).unwrap();
    fx.path = spaced;
    let (id, ws) = start(&fx.path);
    let doc = json(&ws, &["abandon", &id], 2);
    assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
    assert_eq!(doc["error"]["code"], "caller-in-worktree", "{doc}");
    let hint = doc["error"]["next"][0]["command"].as_str().unwrap();
    let binary = Path::new(env!("CARGO_BIN_EXE_stw"));
    let path = format!(
        "{}:{}",
        binary.parent().unwrap().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let result = Command::new("sh")
        .arg("-c")
        .arg(format!("{hint} --json"))
        .env("PATH", path)
        .current_dir(&ws)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(0), "{hint}: {result:?}");
}
