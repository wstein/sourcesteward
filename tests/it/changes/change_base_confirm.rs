//! A `rewrite` edge is followed by a base fact where the recorded base still bounds the work: readers do not assume the
//! old base behind such an edge. In throwaway repositories.
use std::path::Path;

use serde_json::Value;

use super::change::{commit, fixture, gcommit, git, json, record, start, state};
use super::change_save_base::{conflicting, rebase_with_conflict};

/// Two saved commits of a new change above `main`. Returns (fixture, id, worktree, base).
fn two_commits() -> (crate::common::Fx, String, std::path::PathBuf, String) {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    commit(&ws, "two", "2\n", "two");
    json(&fx.path, &["save", &id], 0);
    (fx, id, ws, base)
}

/// One commit of the change in place of everything above `onto`: a rewrite for the save.
fn squash(ws: &Path, id: &str, onto: &str) {
    git(ws, &["reset", "-q", "--soft", onto]);
    git(ws, &["commit", "-qm", &format!("squashed\n\nStw-Id: {id}")]);
}

/// The base facts and edges after the start, as `kind` and `why`, in the order of the record.
fn steps(fx: &crate::common::Fx, id: &str) -> Vec<String> {
    record(fx, id)["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| match f["k"].as_str()? {
            "edge" => Some(format!("edge {}", f["kind"].as_str()?)),
            "base" => Some(format!("base {} {}", f["why"].as_str()?, f["v"].as_str()?)),
            _ => None,
        })
        .collect()
}

fn last_two(fx: &crate::common::Fx, id: &str) -> Vec<String> {
    let all = steps(fx, id);
    all[all.len() - 2..].to_vec()
}

fn last(fx: &crate::common::Fx, id: &str) -> String {
    steps(fx, id).pop().unwrap()
}

#[test]
fn a_rewrite_on_the_same_base_records_the_base_again() {
    let (fx, id, ws, base) = two_commits();
    squash(&ws, &id, &base);
    let before = state(&fx);
    let planned = json(&fx.path, &["save", &id, "--dry-run"], 0);
    assert_eq!(planned["recorded_base"], base.as_str(), "{planned}");
    assert_eq!(state(&fx), before);
    let doc: Value = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    assert_eq!(doc["recorded_base"], base.as_str(), "{doc}");
    assert_eq!(
        last_two(&fx, &id),
        ["edge rewrite".to_string(), format!("base rewrite {base}")]
    );
}

#[test]
fn a_dry_run_counts_the_commits_that_the_save_stamps() {
    let (fx, id, ws, base) = two_commits();
    git(&ws, &["reset", "-q", "--soft", &base]);
    git(&ws, &["commit", "-qm", "squashed without a trailer"]);
    let planned = json(&fx.path, &["save", &id, "--dry-run"], 0);
    assert_eq!(planned["recorded_base"], base.as_str(), "{planned}");
    json(&fx.path, &["save", &id], 0);
    assert_eq!(last(&fx, &id), format!("base rewrite {base}"));
}

#[test]
fn a_plain_amend_needs_no_new_base_fact() {
    let (fx, id, ws, _) = two_commits();
    git(
        &ws,
        &[
            "commit",
            "-q",
            "--amend",
            "-m",
            &format!("two, reworded\n\nStw-Id: {id}"),
        ],
    );
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "amend", "{doc}");
    assert_eq!(last(&fx, &id), "edge amend");
}

#[test]
fn a_rewrite_on_a_newer_main_records_the_new_branch_point() {
    let (fx, id, ws, onto) = conflicting();
    rebase_with_conflict(&ws, &onto, "merged\n");
    json(&fx.path, &["save", &id], 0);
    assert_eq!(
        last_two(&fx, &id),
        ["edge rewrite".to_string(), format!("base rewrite {onto}")]
    );
}

#[test]
fn a_rewrite_of_a_stacked_change_records_the_head_of_its_parent() {
    let fx = fixture();
    let (parent, pws) = start(&fx.path);
    let below = commit(&pws, "p", "p\n", "parent");
    json(&fx.path, &["save", &parent], 0);
    let doc = json(&fx.path, &["start", "--name", "child", "--base", &below], 0);
    let child = doc["change"]["id"].as_str().unwrap().to_string();
    let cws = std::path::PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    commit(&cws, "c", "c\n", "child");
    commit(&cws, "d", "d\n", "child, more");
    json(&fx.path, &["save", &child], 0);
    squash(&cws, &child, &below);
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    assert_eq!(last(&fx, &child), format!("base rewrite {below}"));
}

#[test]
fn a_commit_that_is_not_the_changes_leaves_the_base_unconfirmed() {
    let (fx, id, ws, base) = two_commits();
    // a colleague's branch on top of the base, and the own work squashed on top of it
    git(&fx.path, &["switch", "-qc", "topic"]);
    let theirs = gcommit(&fx.path, "theirs", "t\n", "their work");
    git(&fx.path, &["switch", "-q", "main"]);
    git(&ws, &["rebase", "-q", "--onto", &theirs, &base]);
    squash(&ws, &id, &theirs);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    assert_eq!(doc["change"]["base"], base.as_str(), "{doc}");
    assert_eq!(last(&fx, &id), "edge rewrite");
}

#[test]
fn a_merge_leaves_the_base_unconfirmed_and_save_base_records_it() {
    let (fx, id, ws, base) = two_commits();
    // another commit of the change beside the first, joined by a merge: the second is replaced
    let one = git(&ws, &["rev-parse", "HEAD^"]);
    git(&ws, &["reset", "-q", "--hard", &base]);
    gcommit(&ws, "three", "3\n", &format!("three\n\nStw-Id: {id}"));
    git(
        &ws,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            &format!("join\n\nStw-Id: {id}"),
            &one,
        ],
    );
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    assert_eq!(last(&fx, &id), "edge rewrite");
    let doc = json(&fx.path, &["save", &id, "--base", &base], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(last(&fx, &id), format!("base explicit {base}"));
    let again = json(&fx.path, &["save", &id, "--base", &base], 0);
    assert_eq!(again["outcome"], "unchanged", "{again}");
}
