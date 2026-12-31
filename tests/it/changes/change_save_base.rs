//! `stw change save --base REV`: the owner names the new base after a rebase that changed the patches.
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::json;

use super::change::{commit, fixture, gcommit, git, json, reference, start, state, stw};

/// A commit of the change itself: committed from the worktree with its `Stw-Id` trailer.
pub(super) fn own(ws: &Path, file: &str, content: &str, message: &str) -> String {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["add", "-N", "."]);
    json(ws, &["commit", "-m", message], 0);
    git(ws, &["rev-parse", "HEAD"])
}

/// Rebases onto `onto`, takes `resolved` for the file `a` where it conflicts, and finishes the rebase.
pub(super) fn rebase_with_conflict(ws: &Path, onto: &str, resolved: &str) {
    let out = Command::new("git")
        .current_dir(ws)
        .args(["rebase", onto])
        .output()
        .unwrap();
    assert!(!out.status.success(), "the rebase must conflict: {out:?}");
    fs::write(ws.join("a"), resolved).unwrap();
    git(ws, &["add", "a"]);
    let out = Command::new("git")
        .current_dir(ws)
        .env("GIT_EDITOR", "true")
        .args(["rebase", "--continue"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

/// A change with one commit that edits `a`, saved; the main checkout then edits `a` too.
/// Returns (id, worktree, new base on main).
pub(super) fn conflicting() -> (crate::common::Fx, String, std::path::PathBuf, String) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, "a", "own\n", "own edit");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "a", "main\n", "main edits a");
    (fx, id, ws, onto)
}

#[test]
fn a_rebase_with_conflicts_records_the_new_base_without_the_option() {
    let (fx, id, ws, onto) = conflicting();
    rebase_with_conflict(&ws, &onto, "merged\n");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        onto.as_str(),
        "{doc}"
    );
    assert!(
        doc["data"]["items"][0]["changes"][0]["explicit_base"].is_null(),
        "{doc}"
    );
}

#[test]
fn save_base_records_the_new_base_and_leaves_the_head_as_it_is() {
    let (fx, id, ws, onto) = conflicting();
    rebase_with_conflict(&ws, &onto, "merged\n");
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let doc = json(&fx.path, &["save", &id, "--base", &onto], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["explicit_base"],
        onto.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["after"],
        head.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["after"],
        head.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        onto.as_str(),
        "{doc}"
    );
    assert_eq!(reference(&fx, &id, "head"), head);
    let text = stw(&fx.path, &["save", &id, "--base", &onto]);
    assert!(text.status.success());
    assert!(String::from_utf8(text.stdout)
        .unwrap()
        .contains("up to date"));
}

#[test]
fn save_base_alone_corrects_a_head_that_is_already_saved() {
    let (fx, id, ws, onto) = conflicting();
    // a merge that no branch holds: the plain save does not see where the own work starts
    let tree = git(&fx.path, &["rev-parse", &format!("{onto}^{{tree}}")]);
    let below = git(&fx.path, &["rev-parse", &format!("{onto}^")]);
    let onto = git(
        &fx.path,
        &[
            "commit-tree",
            &tree,
            "-p",
            &onto,
            "-p",
            &below,
            "-m",
            "merge",
        ],
    );
    rebase_with_conflict(&ws, &onto, "merged\n");
    json(&fx.path, &["save", &id], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let doc = json(&fx.path, &["save", &id, "--base", &onto], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"],
        json!(null),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        onto.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["after"],
        head.as_str(),
        "{doc}"
    );
    let text = stw(&fx.path, &["save", &id, "--base", &onto]);
    assert!(String::from_utf8(text.stdout)
        .unwrap()
        .contains("up to date"));
}

#[test]
fn save_base_with_dry_run_writes_nothing() {
    let (fx, id, ws, onto) = conflicting();
    rebase_with_conflict(&ws, &onto, "merged\n");
    let before = state(&fx);
    let doc = json(&fx.path, &["save", &id, "--base", &onto, "--dry-run"], 0);
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["explicit_base"],
        onto.as_str(),
        "{doc}"
    );
    assert_eq!(state(&fx), before);
}

#[test]
fn the_current_base_is_accepted_and_reported_unchanged() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    own(&ws, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let before = state(&fx);
    let doc = json(&fx.path, &["save", &id, "--base", &base], 0);
    assert_eq!(doc["outcome"], "ok", "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["explicit_base"],
        base.as_str(),
        "{doc}"
    );
    assert_eq!(state(&fx), before);
}

#[test]
fn save_base_refuses_what_is_no_base_of_the_head() {
    let (fx, id, ws, onto) = conflicting();
    let fixture_base = git(&fx.path, &["rev-parse", &format!("{onto}^")]);
    let blob = git(&fx.path, &["rev-parse", "HEAD:a"]);
    rebase_with_conflict(&ws, &onto, "merged\n");
    let other = commit(&fx.path, "b", "b\n", "later on main");
    let own_two = own(&ws, "two", "2\n", "two");
    let refused = |rev: &str, code: &str| {
        let before = state(&fx);
        let doc = json(&fx.path, &["save", &id, "--base", rev], 2);
        assert_eq!(doc["outcome"], "refused", "{doc}");
        assert_eq!(doc["error"]["code"], code, "{doc}");
        assert!(
            !doc["error"]["next"][0]["command"]
                .as_str()
                .unwrap()
                .is_empty(),
            "{doc}"
        );
        assert_eq!(state(&fx), before, "{code}");
    };
    refused("no-such-rev", "missing-rev");
    refused(&blob, "missing-rev");
    refused(&other, "base-not-ancestor");
    // `onto` is a commit of main between the old base and the own commits
    refused(&fixture_base, "base-foreign-commit");
    // a commit of the change itself, or its head, is no base: the record would lose its own commits
    let first_own = git(&ws, &["rev-parse", "HEAD^"]);
    assert_ne!(first_own, own_two);
    refused(&first_own, "base-own-commit");
    refused(&own_two, "base-own-commit");
}

#[test]
fn save_base_refuses_a_commit_without_the_trailer_between() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    own(&ws, "one", "1\n", "one");
    gcommit(&ws, "plain", "p\n", "no trailer");
    own(&ws, "two", "2\n", "two");
    let before = state(&fx);
    let doc = json(&fx.path, &["save", &id, "--base", &base], 2);
    assert_eq!(doc["error"]["code"], "base-foreign-commit", "{doc}");
    assert_eq!(state(&fx), before);
}

#[test]
fn save_base_refuses_the_commits_of_another_change() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (parent, pws) = start(&fx.path);
    let parent_head = own(&pws, "p", "p\n", "parent");
    json(&fx.path, &["save", &parent], 0);
    let doc = json(
        &fx.path,
        &["start", "--name", "child", "--base", &parent_head],
        0,
    );
    let child = doc["change"]["id"].as_str().unwrap().to_string();
    let cws = Path::new(doc["change"]["worktree"].as_str().unwrap()).to_path_buf();
    own(&cws, "c", "c\n", "child");
    let before = state(&fx);
    let doc = json(&fx.path, &["save", &child, "--base", &base], 2);
    assert_eq!(doc["error"]["code"], "base-foreign-commit", "{doc}");
    assert_eq!(state(&fx), before);
    // the head of the parent is a base of the child: only its own commit lies above it
    let doc = json(&fx.path, &["save", &child, "--base", &parent_head], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        parent_head.as_str(),
        "{doc}"
    );
}

#[test]
fn a_stacked_child_names_the_parent_head_after_a_rebase_with_conflicts() {
    let fx = fixture();
    let (parent, pws) = start(&fx.path);
    let first = own(&pws, "a", "parent\n", "parent edits a");
    json(&fx.path, &["save", &parent], 0);
    let doc = json(&fx.path, &["start", "--name", "child"], 0);
    let child = doc["change"]["id"].as_str().unwrap().to_string();
    let cws = Path::new(doc["change"]["worktree"].as_str().unwrap()).to_path_buf();
    own(&cws, "a", "child\n", "child edits a");
    json(&fx.path, &["save", &child], 0);
    rebase_with_conflict(&cws, &first, "child on parent\n");
    let doc = json(&fx.path, &["save", &child, "--base", &first], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        first.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["after"],
        git(&cws, &["rev-parse", "HEAD"]).as_str(),
        "{doc}"
    );
}

#[test]
fn the_help_of_save_names_the_base_option() {
    let out = stw(Path::new(env!("CARGO_MANIFEST_DIR")), &["save", "--help"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("--base <REV>"), "{text}");
}

/// A change whose head merges a side branch of one commit; the side commit carries the change's
/// `Stw-Id` or none. Returns (fixture, id, base).
fn merged_side(own_side: bool) -> (crate::common::Fx, String, String) {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    own(&ws, "one", "1\n", "one");
    let head = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", &base]);
    let message = if own_side {
        format!("side\n\nStw-Id: {id}")
    } else {
        "side".to_string()
    };
    gcommit(&ws, "side", "s\n", &message);
    let side = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", &head]);
    git(
        &ws,
        &["merge", "-q", "--no-ff", "-m", "merge the side", &side],
    );
    (fx, id, base)
}

#[test]
fn save_base_skips_merges_and_checks_the_commits_of_their_side() {
    let (fx, id, base) = merged_side(true);
    let doc = json(&fx.path, &["save", &id, "--base", &base], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        base.as_str(),
        "{doc}"
    );

    let (fx, id, base) = merged_side(false);
    let before = state(&fx);
    let doc = json(&fx.path, &["save", &id, "--base", &base], 2);
    assert_eq!(doc["error"]["code"], "base-foreign-commit", "{doc}");
    assert_eq!(state(&fx), before);
}

/// The edge of the newest head in the record.
fn last_edge(fx: &crate::common::Fx, id: &str) -> serde_json::Value {
    super::change::record(fx, id)["facts"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|fact| fact["k"] == "edge")
        .cloned()
        .unwrap()
}

#[test]
fn a_commit_after_a_rebase_with_conflicts_leaves_the_rebase_a_replacement() {
    let (fx, id, ws, onto) = conflicting();
    let old = git(&ws, &["rev-parse", "HEAD"]);
    rebase_with_conflict(&ws, &onto, "merged\n");
    own(&ws, "later", "later\n", "a commit after the rebase");
    json(&fx.path, &["save", &id, "--base", &onto], 0);
    let edge = last_edge(&fx, &id);
    assert_eq!(edge["old"], old.as_str(), "{edge}");
    assert_eq!(edge["supersedes"], true, "{edge}");
    let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{landed}");
}

#[test]
fn several_commits_after_a_rebase_with_conflicts_are_followed_too() {
    let (fx, id, ws, onto) = conflicting();
    rebase_with_conflict(&ws, &onto, "merged\n");
    own(&ws, "later", "later\n", "one");
    own(&ws, "later2", "later\n", "two");
    json(&fx.path, &["save", &id, "--base", &onto], 0);
    assert_eq!(last_edge(&fx, &id)["supersedes"], true);
    let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{landed}");
}

#[test]
fn a_commit_after_a_checkout_of_the_base_is_no_replacement() {
    let (fx, id, ws, _onto) = conflicting();
    let old = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", "HEAD^"]);
    own(&ws, "other", "other\n", "another work");
    json(&fx.path, &["save", &id], 0);
    let edge = last_edge(&fx, &id);
    assert_eq!(edge["old"], old.as_str(), "{edge}");
    assert_eq!(edge["supersedes"], false, "{edge}");
}

#[test]
fn an_expired_reflog_does_not_make_a_local_rewrite_a_foreign_move() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let base = git(&ws, &["rev-parse", "HEAD"]);
    own(&ws, "a", "mine\n", "feat: original");
    own(&ws, "b", "more\n", "feat: more");
    json(&ws, &["save", &id], 0);
    git(&ws, &["reset", "--soft", &base]);
    git(
        &ws,
        &["commit", "-qm", &format!("feat: folded\n\nStw-Id: {id}")],
    );
    let tip = git(&ws, &["rev-parse", "HEAD"]);
    // The latest entry was expired and the log still names older work.
    git(&ws, &["reflog", "delete", "HEAD@{0}"]);
    let saved = json(&ws, &["save", &id], 0);
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{saved}"
    );
    assert_eq!(saved["data"]["items"][0]["changes"][0]["after"], tip);
}

#[test]
fn autosave_reports_the_stamp_when_the_meta_ref_is_locked() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let old = gcommit(&ws, "note", "work\n", "feat: work");
    let lock = fx
        .path
        .join(format!(".git/refs/stw/changes/{id}/meta.lock"));
    fs::write(&lock, "busy").unwrap();
    let refused = json(&fx.path, &["land", &id, "--into", "main"], 1);
    let new = git(&ws, &["rev-parse", "HEAD"]);
    assert_ne!(new, old, "{refused}");
    assert!(
        refused["writes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field == "worktree-head"),
        "{refused}"
    );
    assert!(
        refused["error"]["message"].as_str().unwrap().contains(&new),
        "{refused}"
    );
    assert_eq!(fs::read_to_string(lock).unwrap(), "busy");
}
