//! `stw change purge`: the plan, its checksum, and what it never deletes. Throwaway repositories only.
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json as j, Value};

use super::change::*;
use super::change_close::{live, put, repo};
use crate::common::Fx;

const OLD: &str = "20200101T000000Z";

/// Close a new change and give its trash folder the date `stamp`.
fn closed_at(fx: &Fx, stamp: &str) -> (String, PathBuf) {
    let (id, _) = start(&fx.path);
    let from = text(&json(&fx.path, &["abandon", &id], 0)["trash"]);
    let to = fx.path.join(format!(".worktrees/.trash/{id}-{stamp}"));
    if Path::new(&from) != to {
        git(
            &fx.path,
            &["worktree", "move", &from, &to.display().to_string()],
        );
    }
    (id, to)
}

fn entry<'a>(doc: &'a Value, id: &str) -> &'a Value {
    doc["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == id || e["name"] == id)
        .unwrap_or_else(|| panic!("no entry {id}: {doc}"))
}

fn registered(fx: &Fx, path: &Path) -> bool {
    git(&fx.path, &["worktree", "list"]).contains(&path.display().to_string())
}

#[test]
fn the_plan_names_old_entries_and_deletes_nothing() {
    let fx = repo();
    let (old, old_dir) = closed_at(&fx, OLD);
    let (fresh, fresh_dir) = closed_at(&fx, &stamp_now());
    let doc = json(&fx.path, &["purge"], 0);
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(doc["writes"], j!([]), "{doc}");
    assert_eq!(doc["older_than_days"], 14);
    assert_eq!(doc["max_size"], 2u64 << 30);
    assert_eq!(entry(&doc, &old)["decision"], "delete", "{doc}");
    assert_eq!(entry(&doc, &old)["reason"], "older-than-14d");
    assert_eq!(entry(&doc, &fresh)["decision"], "keep", "{doc}");
    assert_eq!(doc["delete_count"], 1);
    assert_eq!(doc["plan_sum"].as_str().unwrap().len(), 64);
    assert!(old_dir.is_dir() && fresh_dir.is_dir());
    // the age is a day count: 14d keeps what is younger, 0d takes everything
    let doc = json(&fx.path, &["purge", "--older-than", "0d"], 0);
    assert_eq!(doc["delete_count"], 2, "{doc}");
    let doc = json(&fx.path, &["purge", "--older-than", "99999d"], 0);
    assert_eq!(doc["delete_count"], 0, "{doc}");
}

fn stamp_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    stw::lint_pr_cmd::rfc3339_utc(now).replace(['-', ':'], "")
}

#[test]
fn apply_needs_the_checksum_of_the_plan_and_deletes_only_what_it_names() {
    let fx = repo();
    let (_, old_dir) = closed_at(&fx, OLD);
    let (_, fresh_dir) = closed_at(&fx, &stamp_now());
    let plan = json(&fx.path, &["purge"], 0);
    let sum = text(&plan["plan_sum"]);

    let doc = json(&fx.path, &["purge", "--apply"], 2);
    assert_eq!(doc["error"]["code"], "plan-sum-required", "{doc}");
    let doc = json(&fx.path, &["purge", "--apply", "--plan-sum", "XYZ"], 2);
    assert_eq!(doc["error"]["code"], "bad-plan-sum", "{doc}");
    let other = "0".repeat(64);
    let doc = json(&fx.path, &["purge", "--apply", "--plan-sum", &other], 1);
    assert_eq!(doc["error"]["code"], "plan-sum-mismatch", "{doc}");
    // another option is another plan
    let doc = json(
        &fx.path,
        &["purge", "--older-than", "0d", "--apply", "--plan-sum", &sum],
        1,
    );
    assert_eq!(doc["error"]["code"], "plan-sum-mismatch", "{doc}");
    assert!(old_dir.is_dir() && fresh_dir.is_dir());

    let doc = json(&fx.path, &["purge", "--apply", "--plan-sum", &sum], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(doc["deleted"], 1, "{doc}");
    assert!(!old_dir.exists() && fresh_dir.is_dir());
    assert!(!registered(&fx, &old_dir) && registered(&fx, &fresh_dir));
    assert_eq!(git(&fx.path, &["worktree", "list"]).lines().count(), 2);
    // the plan is empty now, and the checksum of the old plan is stale
    assert_eq!(json(&fx.path, &["purge"], 0)["delete_count"], 0);
    let doc = json(&fx.path, &["purge", "--apply", "--plan-sum", &sum], 1);
    assert_eq!(doc["error"]["code"], "plan-sum-mismatch", "{doc}");
}

#[test]
fn the_size_limit_takes_the_oldest_entries_first_and_stops_when_it_fits() {
    let fx = repo();
    let mut dirs = Vec::new();
    for stamp in ["20250101T000000Z", "20250102T000000Z", "20250103T000000Z"] {
        let (id, ws) = start(&fx.path);
        put(&ws, "build/data", &"x".repeat(10_000));
        let from = text(&json(&fx.path, &["abandon", &id], 0)["trash"]);
        let to = fx.path.join(format!(".worktrees/.trash/{id}-{stamp}"));
        git(
            &fx.path,
            &["worktree", "move", &from, &to.display().to_string()],
        );
        dirs.push((id, to));
    }
    let args = ["purge", "--older-than", "99999d"];
    let doc = json(&fx.path, &args, 0);
    assert_eq!(doc["delete_count"], 0, "{doc}");
    let size = entry(&doc, &dirs[0].0)["size"].as_u64().unwrap();
    assert!(size > 10_000);
    // room for two entries: the oldest goes, the others stay
    let limit = (2 * size).to_string();
    let doc = json(&fx.path, &[&args[..], &["--max-size", &limit]].concat(), 0);
    assert_eq!(doc["delete_count"], 1, "{doc}");
    assert_eq!(entry(&doc, &dirs[0].0)["decision"], "delete");
    assert_eq!(entry(&doc, &dirs[0].0)["reason"], "over-max-size");
    assert_eq!(entry(&doc, &dirs[1].0)["decision"], "keep");
    // room for one: two go
    let limit = size.to_string();
    let doc = json(&fx.path, &[&args[..], &["--max-size", &limit]].concat(), 0);
    assert_eq!(doc["delete_count"], 2, "{doc}");
    assert_eq!(entry(&doc, &dirs[2].0)["decision"], "keep");
    let sum = text(&doc["plan_sum"]);
    let applied = [
        &args[..],
        &["--max-size", &limit, "--apply", "--plan-sum", &sum],
    ]
    .concat();
    json(&fx.path, &applied, 0);
    assert!(!dirs[0].1.exists() && !dirs[1].1.exists() && dirs[2].1.is_dir());
}

#[test]
fn nothing_but_a_folder_directly_in_the_trash_is_deleted() {
    let fx = repo();
    let outside = tempfile::tempdir().unwrap();
    put(outside.path(), "precious", "keep");
    let trash = fx.path.join(".worktrees/.trash");
    fs::create_dir_all(&trash).unwrap();
    let (_, old_dir) = closed_at(&fx, OLD);
    // a link under a valid name, a folder with another name, a plain file
    let link = trash.join(format!("W7RX2G077QV4-{OLD}"));
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    put(&trash, "junk/file", "j");
    put(&trash, "stray.txt", "s");
    // the worktree of an open change (a run killed after the move)
    let (open, ws) = start(&fx.path);
    let bin = tempfile::tempdir().unwrap();
    let path = fake_git_wrapping(bin.path(), "worktree move", "", "kill -KILL $PPID");
    run_with_path(&fx.path, &["abandon", &open], &path);
    assert!(!ws.exists() && live(&fx, &open));
    let from = fs::read_dir(&trash)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.to_string_lossy().contains(&open))
        .unwrap();
    let held = trash.join(format!("{open}-{OLD}"));
    git(
        &fx.path,
        &[
            "worktree",
            "move",
            &from.display().to_string(),
            &held.display().to_string(),
        ],
    );
    // a repository of its own under a valid name
    let own = trash.join(format!("K7M39QW2X4TB-{OLD}"));
    fs::create_dir_all(&own).unwrap();
    git(&own, &["init", "-q", "."]);

    let doc = json(&fx.path, &["purge", "--older-than", "1d"], 0);
    let why = |name: &str| text(&entry(&doc, name)["reason"]);
    assert_eq!(
        why(&format!("W7RX2G077QV4-{OLD}")),
        "not-a-directory",
        "{doc}"
    );
    assert_eq!(why("junk"), "unknown-name");
    assert_eq!(why("stray.txt"), "not-a-directory");
    assert_eq!(why(&open), "change-open");
    assert_eq!(why(&format!("K7M39QW2X4TB-{OLD}")), "registered-elsewhere");
    assert_eq!(doc["delete_count"], 1, "{doc}");
    let sum = text(&doc["plan_sum"]);
    json(
        &fx.path,
        &["purge", "--older-than", "1d", "--apply", "--plan-sum", &sum],
        0,
    );
    assert!(!old_dir.exists());
    assert!(outside.path().join("precious").is_file());
    assert!(link.symlink_metadata().is_ok() && trash.join("junk/file").is_file());
    assert!(trash.join("stray.txt").is_file() && held.is_dir() && own.join(".git").is_dir());
}

#[test]
fn a_locked_entry_is_reported_and_the_rest_is_still_deleted() {
    let fx = repo();
    let (_, locked) = closed_at(&fx, OLD);
    let (_, plain) = closed_at(&fx, "20200102T000000Z");
    git(
        &fx.path,
        &["worktree", "lock", &locked.display().to_string()],
    );
    let sum = text(&json(&fx.path, &["purge"], 0)["plan_sum"]);
    let doc = json(&fx.path, &["purge", "--apply", "--plan-sum", &sum], 1);
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("failed 1"),
        "{doc}"
    );
    assert!(locked.is_dir() && !plain.exists());
}

#[test]
fn an_empty_or_missing_trash_has_an_empty_plan_and_bad_options_are_usage_errors() {
    let fx = repo();
    let doc = json(&fx.path, &["purge"], 0);
    assert_eq!(doc["entries"], j!([]), "{doc}");
    assert!(!fx.path.join(".worktrees/.trash").exists());
    for (args, code) in [
        (vec!["purge", "--older-than", "14"], "bad-older-than"),
        (vec!["purge", "--max-size", "lots"], "bad-max-size"),
        (vec!["purge", "--plan-sum", &"0".repeat(64)], "usage"),
    ] {
        let doc = json(&fx.path, &args, 2);
        assert_eq!(doc["error"]["code"], code, "{doc}");
    }
}
