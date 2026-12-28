//! `review start`, `change prepare`, `change land` and `change publish` save the work of a change first (S1),
//! and only a clean, detached worktree outside a Git operation.
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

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
            "change",
            "prepare",
            &id,
            "--into",
            TARGET,
            "--expect-head",
            &new,
            "--expect-target",
            &tip,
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
            "change",
            "land",
            &id,
            "--into",
            TARGET,
            "--expect-head",
            &new,
            "--expect-target",
            &tip,
            "--reviewed",
        ],
        0,
    );
    let step = &doc["data"]["items"][0]["changes"][0];
    assert_eq!(step["change"], id, "{doc}");
    assert_eq!(step["auto_save"]["previous_head"], old.as_str(), "{doc}");
    assert_eq!(step["auto_save"]["new_head"], new.as_str(), "{doc}");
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
    let (id, ws, saved, new) = amended(&fx);
    fs::write(ws.join("stray"), "x\n").unwrap();
    let doc = change(&fx.path, &["publish", &id, "--branch", "x"], 1);
    assert_eq!(doc["error"]["code"], "unsaved-commits", "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
    let doc = review(&fx.path, "terra-1", &["start", &id], 0);
    no_auto_save(&doc);
    assert_eq!(saved_head(&fx, &id), saved);
    assert_left_out(&doc, &id, &saved, &new);
    // the way the warning names works with the changes still there
    change(&ws, &["save", &id], 0);
    let doc = review(&fx.path, "terra-1", &["start", &id], 0);
    assert!(doc.get("warnings").is_none(), "{doc}");
    let summary = doc["summary"].as_str().unwrap();
    assert!(summary.contains(&format!("head={new}")), "{doc}");
}

/// The request is on the saved head and says which head of the worktree it leaves out.
fn assert_left_out(doc: &serde_json::Value, id: &str, saved: &str, left: &str) {
    let summary = doc["summary"].as_str().unwrap();
    assert!(summary.contains(&format!("head={saved}")), "{doc}");
    let warnings = doc["warnings"].as_array().expect("a warning");
    assert_eq!(warnings.len(), 1, "{doc}");
    let warning = warnings[0].as_str().unwrap();
    assert!(warning.contains(left), "{doc}");
    assert!(warning.contains(&format!("stw change save {id}")), "{doc}");
}

#[test]
fn review_start_prints_the_warning_about_unsaved_commits() {
    let fx = fixture();
    let (id, ws, _saved, new) = amended(&fx);
    fs::write(ws.join("stray"), "x\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_AGENT", "terra-1")
        .stdin(Stdio::null())
        .args(["review", "start", &id])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(out.starts_with("Warning: "), "{out}");
    assert!(out.contains(&new), "{out}");
}

#[test]
fn review_start_does_not_warn_without_unsaved_commits() {
    let fx = fixture();
    let (id, ws, saved, _new) = amended(&fx);
    // back on the saved head, with changes that are in no commit
    git(&ws, &["reset", "-q", "--hard", &saved]);
    fs::write(ws.join("stray"), "x\n").unwrap();
    let doc = review(&fx.path, "terra-1", &["start", &id], 0);
    assert!(doc.get("warnings").is_none(), "{doc}");
}

#[test]
fn review_start_does_not_warn_about_a_checkout_of_other_work() {
    let fx = fixture();
    let (id, ws, _saved, _new) = amended(&fx);
    change(&ws, &["save", &id], 0);
    // a commit of main that the Change never had
    commit(&fx.path, "elsewhere", "1\n", "Other work");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    let doc = review(&fx.path, "terra-1", &["start", &id], 0);
    assert!(doc.get("warnings").is_none(), "{doc}");
}

#[test]
fn a_rebase_in_progress_is_not_saved() {
    let fx = fixture();
    let (id, ws, saved, new) = amended(&fx);
    let admin = git(&ws, &["rev-parse", "--absolute-git-dir"]);
    fs::create_dir(Path::new(&admin).join("rebase-merge")).unwrap();
    let doc = review(&fx.path, "terra-1", &["start", &id], 0);
    no_auto_save(&doc);
    assert_eq!(saved_head(&fx, &id), saved);
    assert_left_out(&doc, &id, &saved, &new);
}

#[test]
fn dry_runs_and_reads_do_not_save() {
    let fx = lines_fixture();
    let (id, _ws, old, new, tip) = rebased_outside(&fx);
    let before = record(&fx, &id);
    change(
        &fx.path,
        &[
            "land",
            &id,
            "--into",
            TARGET,
            "--expect-head",
            &new,
            "--expect-target",
            &tip,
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
    assert_eq!(
        doc["writes"],
        serde_json::json!(["local-ref", "file"]),
        "{doc}"
    );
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
    let step = &doc["data"]["items"][0]["changes"][0];
    assert_eq!(step["change"], id, "{doc}");
    assert_eq!(
        doc["writes"],
        serde_json::json!(["local-ref", "file"]),
        "{doc}"
    );
    assert_eq!(step["auto_save"]["previous_head"], saved, "{doc}");
    assert_eq!(step["auto_save"]["new_head"], new, "{doc}");
    assert_eq!(saved_head(&fx, &id), new);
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
            "prepare",
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            &saved,
            "--expect-target",
            &target,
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
    assert_eq!(
        message, "branch name refs/heads/main is not allowed",
        "{doc}"
    );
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
    let doc = review(
        &fx.path,
        "terra-1",
        &["start", &id, "--reviewer", "bad id!"],
        2,
    );
    assert_eq!(doc["code"], "usage", "{doc}");
    assert_refused_after_save(&fx, &id, &doc, &saved, &new);
}

/// The six ways that save a Change, each with the arguments from the main work tree.
const WAYS: [&str; 6] = [
    "review start",
    "publish",
    "prepare",
    "rebase",
    "land",
    "save",
];

/// A Change with the saved commits `one` and `two`, the second by another author; (id, worktree, saved head).
fn two_saved(fx: &Fx) -> (String, std::path::PathBuf, String) {
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "Work one");
    fs::write(ws.join("two"), "2\n").unwrap();
    git(&ws, &["add", "-A"]);
    let message = format!("Work two\n\nStw-Id: {id}");
    git(
        &ws,
        &[
            "commit",
            "-q",
            "--author",
            "Other <other@example.invalid>",
            "-m",
            &message,
        ],
    );
    change(&ws, &["save", &id], 0);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    (id, ws, saved)
}

fn way(fx: &Fx, id: &str, ws: &Path, way: &str, exit: i32) -> serde_json::Value {
    let head = git(ws, &["rev-parse", "HEAD"]);
    let main = git(&fx.path, &["rev-parse", "main"]);
    match way {
        "review start" => review(&fx.path, "terra-1", &["start", id], exit),
        "publish" => change(&fx.path, &["publish", id, "--branch", "x"], exit),
        "prepare" => change(
            &fx.path,
            &[
                "prepare",
                id,
                "--into",
                "refs/heads/main",
                "--expect-head",
                &head,
                "--expect-target",
                &main,
            ],
            exit,
        ),
        way => change(&fx.path, &[way, id], exit),
    }
}

fn code(doc: &serde_json::Value) -> &str {
    doc["code"]
        .as_str()
        .or_else(|| doc["error"]["code"].as_str())
        .unwrap_or_default()
}

/// Ways to leave commits of the saved head out.
fn leave_out(ws: &Path, how: &str) {
    match how {
        "base" => {
            git(ws, &["checkout", "-q", "--detach", "main"]);
        }
        "older" => {
            git(ws, &["checkout", "-q", "--detach", "HEAD~1"]);
        }
        _ => {
            git(ws, &["reset", "-q", "--hard", "HEAD~1"]);
            commit(ws, "three", "3\n", "Work three");
        }
    }
}

#[test]
fn no_auto_save_leaves_a_saved_commit_out() {
    for how in ["base", "older", "recommit"] {
        for name in WAYS.iter().filter(|name| **name != "save") {
            let fx = fixture();
            let (id, ws, saved) = two_saved(&fx);
            leave_out(&ws, how);
            let doc = way(&fx, &id, &ws, name, 1);
            assert_eq!(code(&doc), "commits-would-drop", "{how} {name}: {doc}");
            assert!(doc.to_string().contains("Work two"), "{how} {name}: {doc}");
            assert!(doc.to_string().contains("Other"), "{how} {name}: {doc}");
            assert_eq!(saved_head(&fx, &id), saved, "{how} {name}");
        }
    }
}

#[test]
fn an_explicit_save_names_what_it_leaves_out_and_undo_brings_it_back() {
    for how in ["base", "older", "recommit"] {
        let fx = fixture();
        let (id, ws, saved) = two_saved(&fx);
        leave_out(&ws, how);
        let doc = way(&fx, &id, &ws, "save", 0);
        let warning = doc["data"]["items"][0]["changes"][0]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["code"] == "commits-dropped")
            .unwrap_or_else(|| panic!("{how}: {doc}"));
        let rows = warning["commits"].as_array().unwrap();
        assert!(rows.iter().any(|row| row["title"] == "Work two"), "{doc}");
        assert_ne!(saved_head(&fx, &id), saved, "{how}");
        run(&ws, "terra-1", &["undo"], 0);
        let tree = format!("{}^{{tree}}", saved_head(&fx, &id));
        assert_eq!(
            git(&fx.path, &["rev-parse", &tree]),
            git(&fx.path, &["rev-parse", &format!("{saved}^{{tree}}")]),
            "{how}"
        );
    }
}

#[test]
fn rewriting_the_saved_commits_is_saved_as_before() {
    for how in [
        "amend",
        "amend all",
        "reword",
        "squash",
        "autosquash",
        "reorder",
        "rebase",
    ] {
        let fx = fixture();
        let (id, ws, _saved) = two_saved(&fx);
        let message = format!("Both\n\nStw-Id: {id}");
        match how {
            "amend" => {
                fs::write(ws.join("two"), "2b\n").unwrap();
                git(&ws, &["add", "-A"]);
                git(&ws, &["commit", "-q", "--amend", "--no-edit"]);
            }
            "amend all" => {
                fs::write(ws.join("two"), "2b\n").unwrap();
                fs::write(ws.join("more"), "m\n").unwrap();
                git(&ws, &["add", "-A"]);
                git(&ws, &["commit", "-q", "--amend", "-m", &message]);
            }
            "reword" => {
                git(&ws, &["commit", "-q", "--amend", "-m", &message]);
            }
            "squash" => {
                git(&ws, &["reset", "-q", "--soft", "HEAD~2"]);
                git(&ws, &["commit", "-q", "-m", &message]);
            }
            "autosquash" => {
                fs::write(ws.join("two"), "2b\n").unwrap();
                git(&ws, &["commit", "-q", "-a", "--fixup=HEAD"]);
                git(
                    &ws,
                    &[
                        "-c",
                        "sequence.editor=:",
                        "rebase",
                        "-q",
                        "-i",
                        "--autosquash",
                        "HEAD~2",
                    ],
                );
            }
            "reorder" => {
                let two = git(&ws, &["rev-parse", "HEAD"]);
                let one = git(&ws, &["rev-parse", "HEAD~1"]);
                git(&ws, &["reset", "-q", "--hard", "HEAD~2"]);
                git(&ws, &["cherry-pick", &two, &one]);
            }
            _ => {
                commit(&fx.path, "upstream", "u\n", "Upstream");
                git(&ws, &["rebase", "-q", "main"]);
            }
        }
        let new = git(&ws, &["rev-parse", "HEAD"]);
        let doc = review(&fx.path, "terra-1", &["start", &id], 0);
        assert_eq!(doc["auto_save"]["new_head"], new.as_str(), "{how}: {doc}");
        assert_eq!(saved_head(&fx, &id), new, "{how}");
    }
}

#[test]
fn the_warning_of_a_dirty_worktree_that_lacks_commits_sends_back_and_not_to_save() {
    let fx = fixture();
    let (id, ws, saved) = two_saved(&fx);
    leave_out(&ws, "recommit");
    fs::write(ws.join("stray"), "x\n").unwrap();
    let doc = review(&fx.path, "terra-1", &["start", &id], 0);
    let warning = doc["warnings"][0].as_str().unwrap();
    assert!(
        warning.contains(&format!("checkout --detach {saved}")),
        "{doc}"
    );
    assert!(!warning.contains("stw change save"), "{doc}");
}

/// `reset; commit` is a redo by hand when the new commit changes the same files; it cannot be told from writing
/// something else into them.
#[test]
fn a_redo_by_hand_of_the_same_files_is_saved() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "Work one");
    commit(&ws, "two", "2\n", "Work two");
    change(&ws, &["save", &id], 0);
    let new = redo_by_hand(&ws, &id);
    review(&fx.path, "terra-1", &["start", &id], 0);
    assert_eq!(saved_head(&fx, &id), new);
}

/// Both commits reset and written again as one, with other content and another message; the new head.
fn redo_by_hand(ws: &Path, id: &str) -> String {
    git(ws, &["reset", "-q", "--soft", "HEAD~2"]);
    fs::write(ws.join("two"), "2b\n").unwrap();
    git(ws, &["add", "-A"]);
    git(
        ws,
        &["commit", "-q", "-m", &format!("Both\n\nStw-Id: {id}")],
    );
    git(ws, &["rev-parse", "HEAD"])
}

#[test]
fn a_redo_by_hand_does_not_stand_for_the_commit_of_another_author() {
    let fx = fixture();
    let (id, ws, saved) = two_saved(&fx);
    redo_by_hand(&ws, &id);
    let doc = review(&fx.path, "terra-1", &["start", &id], 1);
    assert_eq!(code(&doc), "commits-would-drop", "{doc}");
    assert!(doc.to_string().contains("Work two"), "{doc}");
    assert!(!doc.to_string().contains("Work one"), "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
}

/// The stamp of `save` logs only the head, so a commit below it that was stamped looks like one the worktree never
/// made: a checkout there is a `move` to `save`, and the auto-save answers as it does for work.
#[test]
fn a_checkout_of_a_stamped_commit_below_the_head_is_refused_like_work() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "Work one");
    for (file, message) in [
        ("two", "Work two".to_string()),
        ("three", format!("Work three\n\nStw-Id: {id}")),
    ] {
        fs::write(ws.join(file), "x\n").unwrap();
        git(&ws, &["add", "-A"]);
        git(&ws, &["commit", "-q", "-m", &message]);
    }
    change(&ws, &["save", &id], 0);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", "HEAD~1"]);
    let doc = review(&fx.path, "terra-1", &["start", &id], 1);
    assert_eq!(code(&doc), "commits-would-drop", "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
    let doc = change(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "move",
        "{doc}"
    );
    assert!(
        doc["data"]["items"][0]["changes"][0]["warnings"]
            .to_string()
            .contains("commits-dropped"),
        "{doc}"
    );
}

/// Ten numbered lines, the first and the last as given.
fn ten(first: &str, last: &str) -> String {
    format!("{first}\n2\n3\n4\n5\n6\n7\n8\n9\n{last}\n")
}

/// A Change with two saved commits that edit the first line of `f`, on a main that has `f`.
fn two_on_one_file(fx: &Fx, second: &str) -> (String, std::path::PathBuf) {
    commit(&fx.path, "f", &ten("1", "10"), "Add f");
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", &ten("one", "10"), "Work one");
    commit(&ws, "f", &ten("two", "10"), second);
    change(&ws, &["save", &id], 0);
    (id, ws)
}

/// `git rebase -i main`, the todo list edited by the sed `script`.
fn rebase_todo(ws: &Path, script: &str) {
    let editor = format!("sequence.editor=sed -i.bak '{script}'");
    git(
        ws,
        &[
            "-c",
            &editor,
            "-c",
            "core.editor=true",
            "rebase",
            "-q",
            "-i",
            "--autosquash",
            "main",
        ],
    );
}

fn assert_saved(fx: &Fx, id: &str, ws: &Path, how: &str) {
    // the trees: a save stamps a commit that lacks the `Stw-Id` line
    let new = git(ws, &["rev-parse", "HEAD^{tree}"]);
    let doc = review(&fx.path, "terra-1", &["start", id], 0);
    let saved = format!("{}^{{tree}}", saved_head(fx, id));
    assert_eq!(git(&fx.path, &["rev-parse", &saved]), new, "{how}: {doc}");
}

/// A commit of one file, made with Git: also in a rebase, and with other files left out.
fn commit_one(ws: &Path, file: &str, content: &str, message: &str) {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["add", file]);
    git(ws, &["commit", "-q", "-m", message]);
}

#[test]
fn commits_folded_together_by_a_rebase_are_saved() {
    for how in ["autosquash", "squash", "fixup", "squash and more", "split"] {
        let fx = fixture();
        let second = if how == "autosquash" {
            "fixup! Work one"
        } else {
            "Work two"
        };
        let (id, ws) = two_on_one_file(&fx, second);
        // the file differs from the saved head for a reason of its own: main changed its last line
        if how != "squash and more" {
            commit(&fx.path, "f", &ten("1", "ten"), "Upstream");
        }
        match how {
            "autosquash" => rebase_todo(&ws, "s/^noop//"),
            "squash" | "squash and more" => rebase_todo(&ws, "2s/^pick/squash/"),
            "fixup" => rebase_todo(&ws, "2s/^pick/fixup/"),
            _ => {
                rebase_todo(&ws, "2s/^pick/edit/");
                git(&ws, &["reset", "-q", "HEAD~1"]);
                commit_one(&ws, "f", &ten("half", "ten"), "Half");
                commit_one(&ws, "g", "g\n", "Other half");
                git(&ws, &["rebase", "--continue"]);
            }
        }
        if how == "squash and more" {
            commit(&ws, "f", &ten("three", "10"), "Work three");
        }
        assert_saved(&fx, &id, &ws, how);
    }
}

/// The paths of a commit that main has changed too are not redone by main: only commits of the worktree count.
#[test]
fn a_commit_dropped_by_a_rebase_that_folds_others_is_refused() {
    let fx = fixture();
    commit(&fx.path, "f", &ten("1", "10"), "Add f");
    let (id, ws) = start(&fx.path);
    commit(&ws, "a", "1\n", "Work one");
    commit(&ws, "a", "2\n", "Work two");
    commit(&ws, "f", &ten("one", "10"), "Work three");
    change(&ws, &["save", &id], 0);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    fs::write(fx.path.join("f"), ten("1", "ten")).unwrap();
    // another time than the dropped commit: a commit of the same author and time counts as its edit
    git(
        &fx.path,
        &[
            "commit",
            "-q",
            "-a",
            "--date",
            "2001-01-01T00:00:00Z",
            "-m",
            "Upstream",
        ],
    );
    rebase_todo(&ws, "2s/^pick/fixup/;3s/^pick/drop/");
    let doc = review(&fx.path, "terra-1", &["start", &id], 1);
    assert_eq!(code(&doc), "commits-would-drop", "{doc}");
    assert!(doc.to_string().contains("Work three"), "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
}

#[test]
fn commits_written_again_after_a_reset_are_saved() {
    for how in ["two commits", "three commits", "reset and amend"] {
        let fx = fixture();
        let (id, ws) = start(&fx.path);
        commit(&ws, "one", "1\n", "Work one");
        commit(&ws, "two", "2\n", "Work two");
        commit(&ws, "three", "3\n", "Work three");
        change(&ws, &["save", &id], 0);
        let message = format!("Again\n\nStw-Id: {id}");
        match how {
            "two commits" => {
                git(&ws, &["reset", "-q", "HEAD~2"]);
                commit_one(&ws, "two", "2b\n", "Second");
                commit_one(&ws, "three", "3\n", &message);
            }
            "three commits" => {
                git(&ws, &["reset", "-q", "HEAD~3"]);
                commit_one(&ws, "one", "1\n", "First");
                commit_one(&ws, "two", "2\n", "Second");
                commit_one(&ws, "three", "3b\n", &message);
            }
            _ => {
                git(&ws, &["reset", "-q", "--soft", "HEAD~2"]);
                fs::write(ws.join("two"), "2b\n").unwrap();
                git(&ws, &["add", "-A"]);
                git(&ws, &["commit", "-q", "--amend", "-m", &message]);
            }
        }
        assert_saved(&fx, &id, &ws, how);
    }
}

#[test]
fn an_amend_that_replaces_the_last_commit_altogether_is_saved() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "Work one");
    commit(&ws, "two", "2\n", "Work two");
    change(&ws, &["save", &id], 0);
    git(&ws, &["rm", "-q", "two"]);
    fs::write(ws.join("else"), "e\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(
        &ws,
        &[
            "commit",
            "-q",
            "--amend",
            "-m",
            &format!("Something else\n\nStw-Id: {id}"),
        ],
    );
    assert_saved(&fx, &id, &ws, "amend");
}

#[test]
fn a_dry_run_refuses_what_the_run_would_refuse() {
    for how in ["older", "recommit"] {
        let fx = fixture();
        let (id, ws, saved) = two_saved(&fx);
        leave_out(&ws, how);
        for args in [
            &["rebase", id.as_str(), "--dry-run"][..],
            &["land", &id, "--dry-run"],
            &["publish", &id, "--branch", "x", "--dry-run"],
        ] {
            let doc = change(&fx.path, args, 1);
            assert_eq!(code(&doc), "commits-would-drop", "{how} {args:?}: {doc}");
        }
        assert_eq!(saved_head(&fx, &id), saved);
    }
}

/// With commits of its own in the worktree a checkout of the saved head would leave them behind: `save` comes first.
#[test]
fn the_refusal_leads_to_save_when_the_worktree_holds_commits_of_its_own() {
    for (how, next) in [
        ("older", "checkout --detach"),
        ("recommit", "stw change save"),
    ] {
        let fx = fixture();
        let (id, ws, _saved) = two_saved(&fx);
        leave_out(&ws, how);
        let doc = change(&fx.path, &["rebase", &id], 1);
        let advice = doc["error"]["next"].as_str().unwrap_or_default();
        assert!(advice.contains(next), "{how}: {doc}");
        let lost = doc.to_string().contains("not found again");
        assert_eq!(lost, how == "recommit", "{how}: {doc}");
    }
}

/// A commit of main is no edit of a commit of the Change, also with the same author, time and path.
#[test]
fn a_commit_of_main_does_not_stand_for_a_left_out_commit() {
    let fx = fixture();
    commit(&fx.path, "f", &ten("1", "10"), "Add f");
    let (id, ws) = start(&fx.path);
    let at_that_time = |dir: &Path, content: String, message: &str| {
        fs::write(dir.join("f"), content).unwrap();
        git(
            dir,
            &[
                "commit",
                "-q",
                "-a",
                "--date",
                "2001-01-01T00:00:00Z",
                "-m",
                message,
            ],
        );
    };
    at_that_time(&ws, ten("one", "10"), "Work one");
    change(&ws, &["save", &id], 0);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    at_that_time(&fx.path, ten("1", "ten"), "Upstream");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    commit_one(&ws, "g", "g\n", "Other work");
    let doc = review(&fx.path, "terra-1", &["start", &id], 1);
    assert_eq!(code(&doc), "commits-would-drop", "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
}

/// Runs a rebase that stops at conflicts and resolves each one with its own content of `f`; returns the number.
fn rebase_through_conflicts(ws: &Path, script: &str) -> usize {
    let editor = format!("sequence.editor=sed -i.bak '{script}'");
    let run = |args: &[&str]| {
        Command::new("git")
            .current_dir(ws)
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .args(["-c", "core.editor=true"])
            .args(args)
            .output()
            .unwrap()
    };
    let state = ws.join(git(ws, &["rev-parse", "--git-path", "rebase-merge"]));
    run(&["-c", &editor, "rebase", "-q", "-i", "main"]);
    let mut stops = 0;
    while state.exists() {
        stops += 1;
        assert!(stops < 5, "the rebase does not end");
        fs::write(ws.join("f"), ten(&format!("resolved {stops}"), "10")).unwrap();
        git(ws, &["add", "f"]);
        run(&["rebase", "--continue"]);
    }
    stops
}

#[test]
fn commits_folded_together_over_a_conflict_are_saved() {
    for (how, script) in [("fixup", "2s/^pick/fixup/"), ("squash", "2s/^pick/squash/")] {
        let fx = fixture();
        let (id, ws) = two_on_one_file(&fx, "Work two");
        commit(&fx.path, "f", &ten("main", "10"), "Upstream");
        assert_eq!(rebase_through_conflicts(&ws, script), 2, "{how}");
        assert_saved(&fx, &id, &ws, how);
    }
}

#[test]
fn a_commit_dropped_by_a_rebase_is_not_redone_by_a_later_commit() {
    let fx = fixture();
    commit(&fx.path, "f", &ten("1", "10"), "Add f");
    let (id, ws) = start(&fx.path);
    commit(&ws, "g", "g\n", "Work one");
    fs::write(ws.join("f"), ten("two", "10")).unwrap();
    // another time than the later commit: a commit of the same author and time counts as its edit
    git(
        &ws,
        &[
            "commit",
            "-q",
            "-a",
            "--date",
            "2001-01-01T00:00:00Z",
            "-m",
            "Work two",
        ],
    );
    change(&ws, &["save", &id], 0);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    rebase_todo(&ws, "2s/^pick/drop/");
    commit_one(&ws, "f", &ten("three", "10"), "Work three");
    let doc = review(&fx.path, "terra-1", &["start", &id], 1);
    assert_eq!(code(&doc), "commits-would-drop", "{doc}");
    assert!(doc.to_string().contains("Work two"), "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
}

/// A pick that stops at a conflict is logged as `(continue)` too, but folds nothing.
#[test]
fn a_commit_dropped_next_to_a_conflicting_pick_is_refused() {
    let fx = fixture();
    commit(&fx.path, "f", &ten("1", "10"), "Add f");
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", &ten("one", "10"), "Work one");
    fs::write(ws.join("f"), ten("one", "ten")).unwrap();
    // another time than the picked commit: a commit of the same author and time counts as its edit
    git(
        &ws,
        &[
            "commit",
            "-q",
            "-a",
            "--date",
            "2001-01-01T00:00:00Z",
            "-m",
            "Work two",
        ],
    );
    change(&ws, &["save", &id], 0);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    commit(&fx.path, "f", &ten("main", "10"), "Upstream");
    assert_eq!(rebase_through_conflicts(&ws, "2s/^pick/drop/"), 1);
    let doc = review(&fx.path, "terra-1", &["start", &id], 1);
    assert_eq!(code(&doc), "commits-would-drop", "{doc}");
    assert!(doc.to_string().contains("Work two"), "{doc}");
    assert_eq!(saved_head(&fx, &id), saved);
}
