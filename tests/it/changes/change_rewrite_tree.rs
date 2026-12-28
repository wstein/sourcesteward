//! A rewrite in the worktree that changes the tree (an amend with other content, a reset and a new commit, an edit of a
//! lower commit) replaces the old head: after `save` the old head is a predecessor and no second work head.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::change::{fixture, git, json, start};
use super::change_repair::preds;
use crate::common::Fx;

const TEN: &str = "l01\nl02\nl03\nl04\nl05\nl06\nl07\nl08\nl09\nl10\n";

fn with_line(text: &str, n: usize, new: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    lines[n - 1] = new;
    lines.join("\n") + "\n"
}

fn write_f(ws: &Path, n: usize, new: &str) {
    let text = with_line(&fs::read_to_string(ws.join("f")).unwrap(), n, new);
    fs::write(ws.join("f"), text).unwrap();
}

/// One saved commit (line 3) on a base with a ten-line `f`. Returns (fixture, id, worktree, saved head).
fn saved(commits: usize) -> (Fx, String, PathBuf, String) {
    let fx = fixture();
    fs::write(fx.path.join("f"), TEN).unwrap();
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "main: f"]);
    let (id, ws) = start(&fx.path);
    for n in 0..commits {
        write_f(&ws, 3 + 2 * n, &format!("l0{} own", 3 + 2 * n));
        git(&ws, &["add", "-A"]);
        json(&ws, &["commit", "-m", &format!("own{}", n + 1)], 0);
    }
    json(&ws, &["save"], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    (fx, id, ws, head)
}

/// After the rewrite and `save`: one work head (the new one), the old head is its predecessor, land plans.
fn assert_replaced(fx: &Fx, id: &str, ws: &Path, old: &str, what: &str) {
    let saved = json(ws, &["save"], 0);
    let new = git(ws, &["rev-parse", "HEAD"]);
    assert_ne!(new, old, "{what}: the rewrite did not move HEAD");
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["after"],
        new.as_str(),
        "{what}: {saved}"
    );
    let shown = json(&fx.path, &["show", id], 0);
    let change = &shown["data"]["change"];
    assert_eq!(change["head"], new, "{what}: {shown}");
    let sets = change["patch_sets"].as_array().unwrap();
    let current = sets
        .iter()
        .find(|ps| ps["id"] == change["current"])
        .unwrap();
    assert_eq!(current["head"], new, "{what}: {shown}");
    let previous = sets.iter().find(|ps| ps["head"] == old).unwrap();
    assert_eq!(current["predecessor"]["state"], "ok", "{what}: {shown}");
    assert_eq!(
        current["predecessor"]["value"], previous["id"],
        "{what}: {shown}"
    );
    assert!(
        preds(fx, id).lines().any(|head| head == old),
        "{what}: the old head is no predecessor: {shown}"
    );
    let landed = json(&fx.path, &["land", id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{what}: {landed}");
}

#[test]
fn a_git_amend_with_other_content_replaces_the_old_head() {
    let (fx, id, ws, old) = saved(1);
    write_f(&ws, 8, "l08 more");
    git(
        &ws,
        &["commit", "-q", "-a", "--amend", "-m", "own1, changed"],
    );
    assert_replaced(&fx, &id, &ws, &old, "git commit --amend");
}

#[test]
fn a_stw_amend_with_other_content_replaces_the_old_head() {
    let (fx, id, ws, old) = saved(1);
    write_f(&ws, 8, "l08 more");
    git(&ws, &["add", "-A"]);
    json(&ws, &["commit", "--amend", "-m", "own1, changed"], 0);
    assert_replaced(&fx, &id, &ws, &old, "stw commit --amend");
}

#[test]
fn a_soft_reset_and_a_new_commit_with_other_content_replace_the_old_head() {
    let (fx, id, ws, old) = saved(1);
    git(&ws, &["reset", "-q", "--soft", "HEAD~1"]);
    write_f(&ws, 8, "l08 more");
    git(&ws, &["add", "-A"]);
    json(&ws, &["commit", "-m", "own1 again"], 0);
    assert_replaced(&fx, &id, &ws, &old, "reset --soft and commit");
}

#[test]
fn an_amend_of_a_lower_commit_with_other_content_replaces_the_old_head() {
    let (fx, id, ws, old) = saved(2);
    let base = git(&ws, &["rev-parse", "HEAD~2"]);
    let out = Command::new("git")
        .current_dir(&ws)
        .env("GIT_SEQUENCE_EDITOR", "sed -i -e 1s/^pick/edit/")
        .env("GIT_EDITOR", "true")
        .args(["rebase", "-q", "-i", &base])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    write_f(&ws, 9, "l09 lower");
    git(&ws, &["commit", "-q", "-a", "--amend", "--no-edit"]);
    git(&ws, &["rebase", "--continue"]);
    assert_replaced(&fx, &id, &ws, &old, "edit of a lower commit");
}

#[test]
fn an_edit_of_a_lower_commit_that_also_changes_its_message_replaces_the_old_head() {
    let (fx, id, ws, old) = saved(2);
    let base = git(&ws, &["rev-parse", "HEAD~2"]);
    let out = Command::new("git")
        .current_dir(&ws)
        .env("GIT_SEQUENCE_EDITOR", "sed -i -e 1s/^pick/edit/")
        .env("GIT_EDITOR", "true")
        .args(["rebase", "-q", "-i", &base])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    write_f(&ws, 9, "l09 lower");
    git(
        &ws,
        &["commit", "-q", "-a", "--amend", "-m", "own1, other words"],
    );
    git(&ws, &["rebase", "--continue"]);
    assert_replaced(&fx, &id, &ws, &old, "edit with a new message");
}

#[test]
fn a_reset_to_the_base_and_new_commits_replace_the_old_head() {
    let (fx, id, ws, old) = saved(2);
    git(&ws, &["reset", "-q", "--hard", "HEAD~2"]);
    write_f(&ws, 4, "l04 redo");
    git(&ws, &["add", "-A"]);
    json(&ws, &["commit", "-m", "redo one"], 0);
    write_f(&ws, 6, "l06 redo");
    git(&ws, &["add", "-A"]);
    json(&ws, &["commit", "-m", "redo two"], 0);
    assert_replaced(&fx, &id, &ws, &old, "reset and redo");
}

#[test]
fn a_reset_without_a_new_commit_is_no_replacement() {
    let (fx, id, ws, old) = saved(2);
    git(&ws, &["reset", "-q", "--hard", "HEAD~1"]);
    // the commit that was reset away stays the work head, the worktree is not at it
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
    // the preview answers as the run: its auto-save would leave the commit out
    assert_eq!(refused["error"]["code"], "commits-would-drop", "{refused}");
    assert!(
        refused["error"]["message"].as_str().unwrap().contains(&old),
        "{refused}"
    );
}

#[test]
fn a_checkout_of_the_base_and_a_new_commit_are_no_replacement() {
    let (fx, id, ws, _old) = saved(1);
    git(&ws, &["checkout", "-q", "--detach", "HEAD~1"]);
    fs::write(ws.join("g"), "other\n").unwrap();
    git(&ws, &["add", "-A"]);
    json(&ws, &["commit", "-m", "other"], 0);
    json(&ws, &["save"], 0);
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");
}

/// The case of a trailer added afterwards: every commit is picked onto the base again and amended with another message,
/// then one more commit follows.
#[test]
fn commits_made_once_more_with_other_messages_replace_the_old_head() {
    let (fx, id, ws, old) = saved(3);
    let commits = git(&ws, &["rev-list", "--reverse", "HEAD~3..HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", "HEAD~3"]);
    for commit in commits.lines() {
        git(&ws, &["cherry-pick", commit]);
        git(
            &ws,
            &["commit", "-q", "--amend", "-m", &format!("again {commit}")],
        );
    }
    write_f(&ws, 10, "l10 more");
    git(&ws, &["add", "-A"]);
    json(&ws, &["commit", "-m", "one more"], 0);
    assert_replaced(
        &fx,
        &id,
        &ws,
        &old,
        "cherry-picked again with other messages",
    );
}

/// Commits that were not made once more are not replaced by a checkout of the base and a commit.
#[test]
fn a_checkout_of_the_base_and_a_commit_that_misses_a_commit_is_no_replacement() {
    let (fx, id, ws, _old) = saved(2);
    let commits = git(&ws, &["rev-list", "--reverse", "HEAD~2..HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", "HEAD~2"]);
    git(&ws, &["cherry-pick", commits.lines().next().unwrap()]);
    fs::write(ws.join("g"), "instead\n").unwrap();
    git(&ws, &["add", "-A"]);
    json(&ws, &["commit", "-m", "instead of the second"], 0);
    json(&ws, &["save"], 0);
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");
}

/// The real case Q1SR8A9GMV29: the chain was made once more and saved, the reflog still lists every commit of the old
/// chain, and a later save kept the next one of them: the record changed on every save and `land --reviewed` refused.
#[test]
fn the_commits_of_a_rewritten_chain_are_not_kept_one_by_one() {
    let (fx, id, ws, old) = saved(3);
    let commits = git(&ws, &["rev-list", "--reverse", "HEAD~3..HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", "HEAD~3"]);
    for commit in commits.lines() {
        git(&ws, &["cherry-pick", commit]);
        git(
            &ws,
            &["commit", "-q", "--amend", "-m", &format!("again {commit}")],
        );
    }
    let first = json(&ws, &["save"], 0);
    // The pinned Git refs are the evidence, including tips that have no patch-set entry.
    let before = preds(&fx, &id);
    let again = json(&ws, &["save"], 0);
    assert_eq!(again["outcome"], "ok", "{first} {again}");
    let after = preds(&fx, &id);
    assert_eq!(before, after);
    let shown = after;
    for lower in commits.lines().take(2) {
        assert!(
            !shown.contains(lower),
            "{lower} of the old chain was kept: {shown}"
        );
    }
    assert!(shown.contains(&old), "{shown}");
}

/// A chain that a checkout left behind is kept by its tip. The next look must not report a commit below that tip as
/// new kept work: the record changed at every save and `land --reviewed` refused (the case Q1SR8A9GMV29).
#[test]
fn a_kept_tip_covers_the_commits_below_it_on_the_next_look() {
    let fx = fixture();
    fs::write(fx.path.join("f"), TEN).unwrap();
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "main: f"]);
    let (id, ws) = start(&fx.path);
    let base = git(&ws, &["rev-parse", "HEAD"]);
    for n in [3, 5] {
        write_f(&ws, n, &format!("l0{n} first try"));
        git(&ws, &["add", "-A"]);
        json(&ws, &["commit", "-m", &format!("try {n}")], 0);
    }
    let tip = git(&ws, &["rev-parse", "HEAD"]);
    let lower = git(&ws, &["rev-parse", "HEAD~1"]);
    git(&ws, &["checkout", "-q", "--detach", &base]);
    write_f(&ws, 7, "l07 second try");
    git(&ws, &["add", "-A"]);
    json(&ws, &["commit", "-m", "second try"], 0);
    let first = json(&ws, &["save"], 0);
    let shown = preds(&fx, &id);
    assert!(shown.contains(&tip), "{first} {shown}");
    let again = json(&ws, &["save"], 0);
    assert_eq!(again["outcome"], "ok", "{first} {again}");
    let shown = preds(&fx, &id);
    assert!(
        !shown.contains(&lower),
        "{lower} below the kept tip was kept too: {shown}"
    );
}
