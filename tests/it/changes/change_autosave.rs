//! `review start`, `change prepare`, `change land` and `change publish` save the work of a change first (S1),
//! and only a clean, detached worktree outside a Git operation.
use std::{fs, path::Path};

use super::change::{commit, fixture, git, json as change, record, reference, start};
use super::local_review_autocarry::{advance, cleared, lines_fixture, review, run, TARGET};
use crate::common::Fx;

/// A saved change whose worktree was amended outside stw: (id, worktree, saved head, new head). The amended
/// message keeps the `Stw-Id` line, so the save has nothing to stamp and records the head as it is.
fn amended(fx: &Fx) -> (String, std::path::PathBuf, String, String) {
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "Work one");
    change(&ws, &["save", &id], 0);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    fs::write(ws.join("one"), "1b\n").unwrap();
    git(&ws, &["add", "-A"]);
    let message = format!("Work one, amended\n\nStw-Id: {id}");
    git(&ws, &["commit", "-q", "--amend", "-m", &message]);
    let new = git(&ws, &["rev-parse", "HEAD"]);
    assert_ne!(saved, new);
    (id, ws, saved, new)
}

fn saved_head(fx: &Fx, id: &str) -> String {
    reference(fx, id, "head")
}

fn no_auto_save(doc: &serde_json::Value) {
    assert!(doc.get("auto_save").is_none_or(|v| v.is_null()), "{doc}");
}

/// A CLEAR over a saved head, then a pure rebase onto the moved target outside stw:
/// (id, worktree, CLEAR head, rebased head, target tip).
fn rebased_outside(fx: &Fx) -> (String, std::path::PathBuf, String, String, String) {
    let (id, ws, old) = cleared(fx);
    let tip = advance(fx, "upstream", "one\n");
    git(&ws, &["rebase", "-q", &tip]);
    let new = git(&ws, &["rev-parse", "HEAD"]);
    (id, ws, old, new, tip)
}

#[test]
fn review_start_saves_an_unsaved_rewrite_first() {
    let fx = fixture();
    let (id, _ws, saved, new) = amended(&fx);
    let doc = review(&fx.path, "terra-1", &["start", &id], 0);
    assert_eq!(doc["auto_save"]["previous_head"], saved.as_str(), "{doc}");
    assert_eq!(doc["auto_save"]["new_head"], new.as_str());
    let summary = doc["summary"].as_str().unwrap();
    assert!(summary.starts_with("auto-save: "), "{doc}");
    assert!(summary.contains(&format!("head={new}")), "{doc}");
    assert_eq!(saved_head(&fx, &id), new);
}

#[test]
fn prepare_saves_an_unsaved_rebase_first_and_carries_the_clear() {
    let fx = lines_fixture();
    let (id, _ws, old, new, tip) = rebased_outside(&fx);
    let doc = run(
        &fx.path,
        "terra-1",
        &[
            "change", "prepare", &id, "--into", TARGET, "--expect-head", &new,
            "--expect-target", &tip,
        ],
        0,
    );
    assert_eq!(doc["auto_save"]["previous_head"], old.as_str(), "{doc}");
    assert_eq!(doc["auto_save"]["new_head"], new.as_str());
    assert_eq!(doc["auto_save"]["carry"]["carried"], true, "{doc}");
    assert_eq!(saved_head(&fx, &id), new);
}

#[test]
fn land_saves_an_unsaved_rebase_first_and_lands_it_with_the_carried_clear() {
    let fx = lines_fixture();
    let (id, _ws, old, new, tip) = rebased_outside(&fx);
    let doc = run(
        &fx.path,
        "terra-1",
        &[
            "change", "land", &id, "--into", TARGET, "--expect-head", &new,
            "--expect-target", &tip, "--reviewed",
        ],
        0,
    );
    assert_eq!(doc["auto_save"]["previous_head"], old.as_str(), "{doc}");
    assert_eq!(doc["auto_save"]["new_head"], new.as_str());
    assert_eq!(git(&fx.path, &["rev-parse", "staging"]), new);
}

#[test]
fn publish_saves_an_unsaved_rewrite_first() {
    let fx = fixture();
    let (id, _ws, saved, new) = amended(&fx);
    // no CLEAR: the publish itself refuses, the save before it stays
    let doc = change(&fx.path, &["publish", &id, "--branch", "x"], 1);
    assert_ne!(doc["error"]["code"], "unsaved-commits", "{doc}");
    assert_eq!(saved_head(&fx, &id), new);
    assert_ne!(saved_head(&fx, &id), saved);
}

#[test]
fn a_dirty_worktree_is_not_saved() {
    let fx = fixture();
    let (id, ws, saved, _new) = amended(&fx);
    fs::write(ws.join("stray"), "x\n").unwrap();
    let doc = change(&fx.path, &["publish", &id, "--branch", "x"], 1);
    assert_eq!(doc["error"]["code"], "unsaved-commits", "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
    let doc = review(&fx.path, "terra-1", &["start", &id], 0);
    no_auto_save(&doc);
    assert_eq!(saved_head(&fx, &id), saved);
}

#[test]
fn a_rebase_in_progress_is_not_saved() {
    let fx = fixture();
    let (id, ws, saved, _new) = amended(&fx);
    let admin = git(&ws, &["rev-parse", "--absolute-git-dir"]);
    fs::create_dir(Path::new(&admin).join("rebase-merge")).unwrap();
    let doc = review(&fx.path, "terra-1", &["start", &id], 0);
    no_auto_save(&doc);
    assert_eq!(saved_head(&fx, &id), saved);
}

#[test]
fn dry_runs_and_reads_do_not_save() {
    let fx = lines_fixture();
    let (id, _ws, old, new, tip) = rebased_outside(&fx);
    let before = record(&fx, &id);
    change(
        &fx.path,
        &[
            "land", &id, "--into", TARGET, "--expect-head", &new, "--expect-target", &tip,
            "--dry-run",
        ],
        0,
    );
    change(&fx.path, &["publish", &id, "--branch", "x", "--dry-run"], 1);
    change(&fx.path, &["show", &id], 0);
    change(&fx.path, &[], 0);
    review(&fx.path, "terra-1", &["check", &id], 0);
    review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(saved_head(&fx, &id), old);
    assert_eq!(record(&fx, &id), before);
}

/// A refusal after the save still reports the save: `writes` and `auto_save`, and the ref is moved.
fn assert_refused_after_save(fx: &Fx, id: &str, doc: &serde_json::Value, saved: &str, new: &str) {
    assert_eq!(doc["writes"], serde_json::json!(["local-ref", "file"]), "{doc}");
    assert_eq!(doc["auto_save"]["previous_head"], saved, "{doc}");
    assert_eq!(doc["auto_save"]["new_head"], new, "{doc}");
    assert_eq!(saved_head(fx, id), new);
}

#[test]
fn a_land_that_refuses_after_the_save_reports_it() {
    let fx = fixture();
    let (id, _ws, saved, new) = amended(&fx);
    let doc = change(&fx.path, &["land", &id, "--expect-head", &saved], 1);
    assert_eq!(doc["error"]["code"], "review-outdated", "{doc}");
    assert_refused_after_save(&fx, &id, &doc, &saved, &new);
}

#[test]
fn a_publish_that_refuses_after_the_save_reports_it() {
    let fx = fixture();
    let (id, _ws, saved, new) = amended(&fx);
    let doc = change(&fx.path, &["publish", &id, "--branch", "x"], 1);
    assert_refused_after_save(&fx, &id, &doc, &saved, &new);
}

#[test]
fn a_prepare_that_refuses_after_the_save_reports_it() {
    let fx = fixture();
    let (id, _ws, saved, new) = amended(&fx);
    let target = git(&fx.path, &["rev-parse", "HEAD"]);
    let doc = change(
        &fx.path,
        &[
            "prepare", &id, "--into", "refs/heads/main", "--expect-head", &saved,
            "--expect-target", &target,
        ],
        1,
    );
    assert_eq!(doc["error"]["code"], "review-outdated", "{doc}");
    assert_refused_after_save(&fx, &id, &doc, &saved, &new);
}

#[test]
fn a_review_start_that_refuses_after_the_save_reports_it() {
    let fx = fixture();
    let (id, ws, saved, new) = amended(&fx);
    let base = git(&ws, &["rev-parse", &format!("{new}^")]);
    let doc = review(
        &fx.path,
        "terra-1",
        &["start", &id, "--expect-head", &saved, "--base", &base],
        1,
    );
    assert_eq!(doc["code"], "review-head-moved", "{doc}");
    assert_refused_after_save(&fx, &id, &doc, &saved, &new);
}

#[test]
fn a_publish_refused_before_any_push_step_reports_the_save() {
    let fx = fixture();
    let (id, _ws, saved, new) = amended(&fx);
    // no --branch: the preflight refuses, after the save
    let doc = change(&fx.path, &["publish", &id], 2);
    assert_eq!(doc["error"]["code"], "bad-branch", "{doc}");
    assert_refused_after_save(&fx, &id, &doc, &saved, &new);
}

#[test]
fn a_publish_to_main_refuses_before_saving_the_worktree() {
    let fx = fixture();
    let (id, ws, saved, new) = amended(&fx);
    let doc = change(&fx.path, &["publish", &id, "--branch", "main"], 1);
    assert_eq!(doc["error"]["code"], "default-branch", "{doc}");
    no_auto_save(&doc);
    assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), new);
}

#[test]
fn a_publish_with_a_full_integration_ref_refuses_before_saving() {
    let fx = fixture();
    let (id, ws, saved, new) = amended(&fx);
    let doc = change(
        &fx.path,
        &["publish", &id, "--branch", "refs/heads/main"],
        2,
    );
    assert_eq!(doc["error"]["code"], "bad-branch", "{doc}");
    let message = doc["error"]["message"].as_str().unwrap();
    assert_eq!(message, "branch name refs/heads/main is not allowed", "{doc}");
    no_auto_save(&doc);
    assert_eq!(doc["writes"], serde_json::json!([]), "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), new);
}

/// Only the integration branches are refused before the save; another full ref name is refused after it.
#[test]
fn a_publish_with_another_full_ref_name_is_refused_after_the_save() {
    let fx = fixture();
    let (id, _ws, saved, new) = amended(&fx);
    let doc = change(
        &fx.path,
        &["publish", &id, "--branch", "refs/heads/feature"],
        2,
    );
    assert_eq!(doc["error"]["code"], "bad-branch", "{doc}");
    assert_refused_after_save(&fx, &id, &doc, &saved, &new);
}

#[test]
fn a_review_start_that_refuses_its_arguments_reports_the_save() {
    let fx = fixture();
    let (id, _ws, saved, new) = amended(&fx);
    let doc = review(&fx.path, "terra-1", &["start", &id, "--reviewer", "bad id!"], 2);
    assert_eq!(doc["code"], "usage", "{doc}");
    assert_refused_after_save(&fx, &id, &doc, &saved, &new);
}
