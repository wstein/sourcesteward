//! The saved commits of a change, squashed into one onto a target that moved on: the squash replaces the saved head,
//! also when the target changed the same file.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::change::{commit, fixture, git, json, start};
use super::change_repair::as_the_old_save_left_it;
use super::local_review_autocarry::review;
use crate::common::Fx;

fn ten(changed: &[(usize, &str)]) -> String {
    let mut lines: Vec<String> = (1..=10).map(|n| format!("l{n:02}")).collect();
    for (n, text) in changed {
        lines[n - 1] = (*text).to_string();
    }
    lines.join("\n") + "\n"
}

/// A commit of `f` with its own author time: commits of the same second would pass as edits of each other.
fn commit_f(dir: &Path, changed: &[(usize, &str)], year: u32, message: &str) {
    fs::write(dir.join("f"), ten(changed)).unwrap();
    git(dir, &["add", "f"]);
    let date = format!("{year}-01-01T00:00:00Z");
    git(dir, &["commit", "-q", "--date", &date, "-m", message]);
}

/// A change with two saved commits in `f` (lines 3 and 5), then `main` changes line 9 of it.
/// Returns (fixture, id, worktree, saved head).
fn saved_two_on_a_moved_main() -> (Fx, String, PathBuf, String) {
    let fx = fixture();
    commit_f(&fx.path, &[], 2001, "main: f");
    let (id, ws) = start(&fx.path);
    commit_f(&ws, &[(3, "own 3")], 2002, "Work one");
    commit_f(&ws, &[(3, "own 3"), (5, "own 5")], 2003, "Work two");
    json(&ws, &["save"], 0);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    commit_f(&fx.path, &[(9, "upstream 9")], 2004, "Upstream");
    (fx, id, ws, saved)
}

fn squash(ws: &Path, how: &str, saved: &str) {
    match how {
        "rebase -i" => {
            let out = Command::new("git")
                .current_dir(ws)
                .env("GIT_SEQUENCE_EDITOR", "sed -i.bak -e 2s/^pick/squash/")
                .env("GIT_EDITOR", "true")
                .env("GIT_COMMITTER_NAME", "T")
                .env("GIT_COMMITTER_EMAIL", "t@example.com")
                .args(["rebase", "-q", "-i", "main"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        "rebase, then reset" => {
            git(ws, &["rebase", "-q", "main"]);
            git(ws, &["reset", "-q", "--soft", "main"]);
            git(ws, &["commit", "-q", "-m", "Both"]);
        }
        "reset, then rebase" => {
            git(ws, &["reset", "-q", "--soft", "HEAD~2"]);
            git(ws, &["commit", "-q", "-m", "Both"]);
            git(ws, &["rebase", "-q", "main"]);
        }
        _ => {
            git(ws, &["checkout", "-q", "--detach", "main"]);
            git(ws, &["merge", "-q", "--squash", saved]);
            git(ws, &["commit", "-q", "-m", "Both"]);
        }
    }
}

const WAYS: [&str; 4] = [
    "rebase -i",
    "rebase, then reset",
    "reset, then rebase",
    "merge --squash",
];

#[test]
fn a_squash_onto_a_moved_target_replaces_the_saved_head() {
    for how in WAYS {
        let (fx, id, ws, old) = saved_two_on_a_moved_main();
        squash(&ws, how, &old);
        let saved = json(&ws, &["save"], 0);
        assert_eq!(
            saved["data"]["items"][0]["changes"][0]["after"],
            git(&ws, &["rev-parse", "HEAD"]).as_str(),
            "{how}"
        );
        assert!(
            saved
                .to_string()
                .find("previous-head-not-replaced")
                .is_none(),
            "{how}: {saved}"
        );
        let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
        assert_eq!(landed["outcome"], "planned", "{how}: {landed}");
    }
}

#[test]
fn a_squash_onto_a_moved_target_is_saved_without_a_word_of_loss() {
    for how in WAYS {
        let (fx, id, ws, old) = saved_two_on_a_moved_main();
        squash(&ws, how, &old);
        let doc = review(&fx.path, "terra-1", &["start", &id], 0);
        assert!(doc["auto_save"].is_object(), "{how}: {doc}");
        let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
        assert_eq!(landed["outcome"], "planned", "{how}: {landed}");
    }
}

/// Only the whole of the saved commits counts: a squash of a part of them leaves the saved head a work head.
#[test]
fn a_squash_of_a_part_of_the_saved_commits_leaves_two_work_heads() {
    let (fx, id, ws, _old) = saved_two_on_a_moved_main();
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    git(&ws, &["merge", "-q", "--squash", "HEAD@{1}~1"]);
    git(&ws, &["commit", "-q", "-m", "Only one"]);
    json(&ws, &["save"], 0);
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");
}

/// A squash whose content is not the saved one (here a line more) is not proved, and stays refused.
#[test]
fn a_squash_with_other_content_after_a_checkout_leaves_two_work_heads() {
    let (fx, id, ws, old) = saved_two_on_a_moved_main();
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    git(&ws, &["merge", "-q", "--squash", &old]);
    let text = fs::read_to_string(ws.join("f"))
        .unwrap()
        .replace("own 5", "other 5");
    fs::write(ws.join("f"), text).unwrap();
    git(&ws, &["commit", "-q", "-a", "-m", "Both, changed"]);
    json(&ws, &["save"], 0);
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");
}

/// `change repair` judges an edge that an older build stored as no replacement by the same rule.
#[test]
fn repair_heals_a_squash_that_an_older_build_left_as_two_work_heads() {
    for how in WAYS {
        let (fx, id, ws, old) = saved_two_on_a_moved_main();
        squash(&ws, how, &old);
        json(&ws, &["save"], 0);
        as_the_old_save_left_it(&fx, &id);
        let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
        assert_eq!(
            refused["error"]["code"], "several-work-heads",
            "{how}: {refused}"
        );
        json(&fx.path, &["repair", &id], 0);
        let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
        assert_eq!(landed["outcome"], "planned", "{how}: {landed}");
    }
}

/// The search below a new head is one more proof only: where it leaves the history that is there, it proves nothing and
/// the save goes on.
#[test]
fn a_shallow_clone_does_not_stop_the_save() {
    let fx = fixture();
    commit(&fx.path, "m", "1\n", "main 1");
    commit(&fx.path, "m", "2\n", "main 2");
    let clone = fx.path.parent().unwrap().join("shallow");
    let from = format!("file://{}", fx.path.display());
    git(
        &fx.path,
        &[
            "clone",
            "-q",
            "--depth",
            "2",
            &from,
            clone.to_str().unwrap(),
        ],
    );
    git(&clone, &["config", "user.name", "T"]);
    git(&clone, &["config", "user.email", "t@example.com"]);
    let (id, ws) = start(&clone);
    commit(&ws, "one", "1\n", "Work one");
    commit(&ws, "two", "2\n", "Work two");
    json(&ws, &["save"], 0);
    let first = git(&ws, &["rev-parse", "HEAD~1"]);
    git(&ws, &["checkout", "-q", "--detach", "main~1"]);
    commit(&ws, "c", "c\n", "Other work");
    git(&ws, &["merge", "-q", "--no-edit", &first]);
    let saved = json(&ws, &["save"], 0);
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["after"],
        git(&ws, &["rev-parse", "HEAD"]).as_str(),
        "{saved}"
    );
    let landed = json(&clone, &["land", &id, "--dry-run"], 1);
    assert_eq!(landed["outcome"], "refused", "{landed}");
}

/// A commit of main with the saved content, not made in the worktree, does not take the saved commits over.
#[test]
fn a_checkout_of_a_commit_of_main_with_the_saved_content_names_what_is_left_out() {
    let (fx, _id, ws, _old) = saved_two_on_a_moved_main();
    commit_f(
        &fx.path,
        &[(3, "own 3"), (5, "own 5"), (9, "upstream 9")],
        2005,
        "The same, by hand",
    );
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    let saved = json(&ws, &["save"], 0);
    assert!(
        saved["data"]["items"][0]["changes"][0]["warnings"]
            .to_string()
            .contains("commits-dropped"),
        "{saved}"
    );
}

/// A conflict that leaves no marks keeps the side of the target in the merged tree: that proves nothing.
#[test]
fn a_part_of_the_saved_commits_next_to_a_binary_conflict_leaves_two_work_heads() {
    let fx = fixture();
    commit(&fx.path, "bin", "0\0\n", "main: bin");
    let (id, ws) = start(&fx.path);
    commit(&ws, "bin", "own\0\n", "Work one");
    let second = commit(&ws, "x", "x\n", "Work two");
    json(&ws, &["save"], 0);
    commit(&fx.path, "bin", "main\0\n", "Upstream");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    git(&ws, &["cherry-pick", &second]);
    json(&ws, &["save"], 0);
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");
}

/// Saved commits that add up to no change are not proved by any head.
#[test]
fn an_empty_commit_does_not_replace_saved_work_without_a_net_change() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "g", "g\n", "Work one");
    git(&ws, &["revert", "--no-edit", "HEAD"]);
    json(&ws, &["save"], 0);
    commit(&fx.path, "m", "1\n", "Upstream");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    git(&ws, &["commit", "-q", "--allow-empty", "-m", "Nothing"]);
    json(&ws, &["save"], 0);
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");
}

/// The squash may be several commits: here only the merge onto the target, two below the new head, proves it.
#[test]
fn a_replay_in_two_commits_replaces_the_saved_head() {
    let (fx, id, ws, _old) = saved_two_on_a_moved_main();
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    commit_f(
        &ws,
        &[(3, "own 3"), (5, "for now"), (9, "upstream 9")],
        2006,
        "First half",
    );
    commit_f(
        &ws,
        &[(3, "own 3"), (5, "own 5"), (9, "upstream 9")],
        2007,
        "Second half",
    );
    json(&ws, &["save"], 0);
    let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{landed}");
}
