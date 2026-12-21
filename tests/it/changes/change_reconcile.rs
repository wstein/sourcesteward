//! `stw change reconcile`: an open change whose work reached the target without `stw change land` is closed
//! as landed, on proof (an ancestor, or the same Stw-Id and the same patch for every commit) and nothing else.
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::change::*;
use super::change_close::{put, repo};
use crate::common::Fx;

/// A repository whose `origin` is a bare repository with `main` and an `origin/HEAD`.
fn with_origin() -> (Fx, tempfile::TempDir) {
    let fx = repo();
    let bare = crate::common::tempdir();
    let url = bare.path().join("origin.git");
    git(
        bare.path(),
        &["init", "-q", "--bare", url.to_str().unwrap()],
    );
    git(
        &fx.path,
        &["remote", "set-url", "origin", url.to_str().unwrap()],
    );
    git(&fx.path, &["push", "-q", "origin", "main"]);
    git(&fx.path, &["fetch", "-q", "origin"]);
    git(
        &fx.path,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    (fx, bare)
}

/// A commit in the worktree with the `Stw-Id` trailer of the change, then saved.
fn work(fx: &Fx, id: &str, ws: &Path, file: &str, content: &str) -> String {
    let message = format!("add {file}\n\nStw-Id: {id}");
    let head = commit(ws, file, content, &message);
    json(&fx.path, &["save", id], 0);
    head
}

fn status_of(fx: &Fx, id: &str) -> String {
    let doc = json(&fx.path, &["show", id], 0);
    text(&doc["change"]["status"])
}

fn closed_fact(fx: &Fx, id: &str) -> Value {
    let blob = git(
        &fx.path,
        &["cat-file", "blob", &format!("refs/stw/recovery/{id}/meta")],
    );
    let record: Value = serde_json::from_str(&blob).unwrap();
    record["facts"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|f| f["k"] == "closed")
        .unwrap()
        .clone()
}

fn row<'a>(doc: &'a Value, id: &str) -> &'a Value {
    doc["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .unwrap_or_else(|| panic!("no row for {id}: {doc}"))
}

fn ff_main(fx: &Fx, head: &str) {
    git(&fx.path, &["merge", "-q", "--ff-only", head]);
}

/// Main moves on, then takes the commits of `heads` by cherry-pick: other SHAs, the same messages and patches.
fn rebase_merge(fx: &Fx, heads: &[&str]) {
    put(&fx.path, "other", "other\n");
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "other work"]);
    for head in heads {
        git(&fx.path, &["cherry-pick", head]);
    }
}

#[test]
fn a_change_that_main_has_by_fast_forward_is_closed_as_landed() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    let head = work(&fx, &id, &ws, "one", "one\n");
    ff_main(&fx, &head);
    let doc = json(&fx.path, &["reconcile"], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(doc["reconciled"], 1, "{doc}");
    let one = row(&doc, &id);
    assert_eq!(one["state"], "reconciled", "{doc}");
    // both proofs hold and are named on their own
    let both = serde_json::json!(["ancestor", "stw-id+patch-id"]);
    assert_eq!(one["evidence"], both, "{doc}");
    assert_eq!(one["target_ref"], "refs/heads/main");
    assert_eq!(one["target_tip"], head.as_str());
    assert_eq!(status_of(&fx, &id), "landed");
    assert!(!ws.exists(), "the worktree goes to the trash as with land");
    let proof = &closed_fact(&fx, &id)["proof"];
    assert_eq!(proof["kind"], "reconcile", "{proof}");
    assert_eq!(proof["via"], "reconcile");
    assert_eq!(proof["target_ref"], "refs/heads/main");
    assert_eq!(proof["target_tip"], head.as_str());
    assert_eq!(proof["evidence"], both);
    // the way back is the one of land
    json(&fx.path, &["reopen", &id], 0);
    assert_eq!(status_of(&fx, &id), "open");
}

#[test]
fn a_commit_without_a_patch_is_proved_by_ancestry_alone() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    // save stamps the Stw-Id; an empty commit has no patch id, so only the ancestry can prove it
    git(&ws, &["commit", "-q", "--allow-empty", "-m", "empty"]);
    json(&fx.path, &["save", &id], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    ff_main(&fx, &head);
    let doc = json(&fx.path, &["reconcile", &id], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "reconciled", "{doc}");
    assert_eq!(one["evidence"], serde_json::json!(["ancestor"]), "{doc}");
}

#[test]
fn a_rebase_merge_with_other_shas_is_found_by_stw_id_and_patch() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    let first = work(&fx, &id, &ws, "one", "one\n");
    let second = work(&fx, &id, &ws, "two", "two\n");
    rebase_merge(&fx, &[&first, &second]);
    let doc = json(&fx.path, &["reconcile", &id], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "reconciled", "{doc}");
    assert_eq!(
        one["evidence"],
        serde_json::json!(["stw-id+patch-id"]),
        "{doc}"
    );
    assert_eq!(one["commits"], 2, "{doc}");
    assert_eq!(status_of(&fx, &id), "landed");
    let proof = &closed_fact(&fx, &id)["proof"];
    assert_eq!(proof["evidence"], serde_json::json!(["stw-id+patch-id"]));
    assert_eq!(
        proof["target_tip"],
        git(&fx.path, &["rev-parse", "main"]).as_str()
    );
}

#[test]
fn only_some_commits_on_the_target_do_not_count() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    let first = work(&fx, &id, &ws, "one", "one\n");
    work(&fx, &id, &ws, "two", "two\n");
    rebase_merge(&fx, &[&first]);
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile", &id], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "open", "{doc}");
    assert_eq!(one["code"], "partial", "{doc}");
    assert!(
        text(&one["message"]).contains("1 of 2"),
        "names how many commits are there: {doc}"
    );
    assert_eq!(doc["reconciled"], 0);
    assert_eq!(status_of(&fx, &id), "open");
    assert!(ws.exists());
    assert_eq!(state(&fx), before);
}

#[test]
fn the_same_stw_id_with_another_patch_does_not_count() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    work(&fx, &id, &ws, "one", "one\n");
    // main has a commit of the same id, but it adds other content to the same file
    let message = format!("add one\n\nStw-Id: {id}");
    put(&fx.path, "one", "different\n");
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", &message]);
    let doc = json(&fx.path, &["reconcile", &id], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "open", "{doc}");
    assert_eq!(status_of(&fx, &id), "open");
}

#[test]
fn the_same_patch_without_the_stw_id_does_not_count() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    work(&fx, &id, &ws, "one", "one\n");
    put(&fx.path, "one", "one\n");
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "add one by hand"]);
    let doc = json(&fx.path, &["reconcile", &id], 0);
    assert_eq!(row(&doc, &id)["state"], "open", "{doc}");
    assert_eq!(status_of(&fx, &id), "open");
}

#[test]
fn a_dry_run_lists_and_writes_nothing() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    let head = work(&fx, &id, &ws, "one", "one\n");
    ff_main(&fx, &head);
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile", "--dry-run"], 0);
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(row(&doc, &id)["state"], "would-reconcile", "{doc}");
    assert_eq!(doc["reconciled"], 0);
    assert_eq!(doc["writes"].as_array().unwrap().len(), 0, "{doc}");
    assert_eq!(state(&fx), before);
    assert_eq!(status_of(&fx, &id), "open");
    let out = stw(&fx.path, &["reconcile", "--dry-run"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("would reconcile"));
}

#[test]
fn an_explicit_target_replaces_the_default() {
    let (fx, _bare) = with_origin();
    git(&fx.path, &["branch", "release"]);
    let (id, ws) = start(&fx.path);
    let head = work(&fx, &id, &ws, "one", "one\n");
    git(&fx.path, &["branch", "-f", "release", &head]);
    // main does not have it: the default finds nothing, the named branch does
    let doc = json(&fx.path, &["reconcile", &id], 0);
    assert_eq!(row(&doc, &id)["state"], "open", "{doc}");
    let doc = json(&fx.path, &["reconcile", &id, "--into", "release"], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "reconciled", "{doc}");
    assert_eq!(one["target_ref"], "refs/heads/release");
    assert!(!ws.exists());
}

#[test]
fn without_a_default_branch_nothing_is_guessed() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let head = work(&fx, &id, &ws, "one", "one\n");
    ff_main(&fx, &head);
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile"], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "skipped", "{doc}");
    assert_eq!(one["code"], "no-default-branch", "{doc}");
    assert_eq!(state(&fx), before);
    assert_eq!(status_of(&fx, &id), "open");
    // naming the target does it
    let doc = json(&fx.path, &["reconcile", "--into", "main"], 0);
    assert_eq!(row(&doc, &id)["state"], "reconciled", "{doc}");
}

#[test]
fn a_change_without_commits_is_not_the_one_work_head_and_stays_open() {
    let (fx, _bare) = with_origin();
    // its head is the base, which main has: only the missing work of its own keeps it open
    let (id, ws) = start(&fx.path);
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile", &id], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "skipped", "{doc}");
    assert_eq!(one["code"], "no-commits", "{doc}");
    assert_eq!(state(&fx), before);
    assert!(ws.exists());
}

#[test]
fn an_unreadable_target_is_a_warning_and_the_change_stays_open() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    work(&fx, &id, &ws, "one", "one\n");
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile", "--into", "nothing"], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "skipped", "{doc}");
    assert_eq!(one["code"], "missing-branch", "{doc}");
    assert_eq!(state(&fx), before);
}

#[test]
fn a_change_that_the_target_lacks_stays_open() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    work(&fx, &id, &ws, "one", "one\n");
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile"], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "open", "{doc}");
    assert_eq!(one["code"], "not-on-target", "{doc}");
    assert_eq!(state(&fx), before);
}

#[test]
fn without_an_id_every_open_change_is_looked_at() {
    let (fx, _bare) = with_origin();
    let (landed, ws) = start(&fx.path);
    let head = work(&fx, &landed, &ws, "one", "one\n");
    ff_main(&fx, &head);
    let (waiting, ws2) = start(&fx.path);
    work(&fx, &waiting, &ws2, "two", "two\n");
    let doc = json(&fx.path, &["reconcile"], 0);
    assert_eq!(row(&doc, &landed)["state"], "reconciled", "{doc}");
    assert_eq!(row(&doc, &waiting)["state"], "open", "{doc}");
    assert_eq!(doc["reconciled"], 1);
    assert_eq!(status_of(&fx, &waiting), "open");
}

#[test]
fn an_abandoned_change_is_ignored() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    let head = work(&fx, &id, &ws, "one", "one\n");
    ff_main(&fx, &head);
    json(&fx.path, &["abandon", &id], 0);
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile"], 0);
    assert!(
        doc["changes"].as_array().unwrap().is_empty(),
        "it is not open: {doc}"
    );
    let doc = json(&fx.path, &["reconcile", &id], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "ignored", "{doc}");
    assert_eq!(one["code"], "abandoned", "{doc}");
    assert_eq!(state(&fx), before);
    assert_eq!(status_of(&fx, &id), "abandoned");
}

#[test]
fn commits_that_the_record_does_not_hold_block_the_change() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    work(&fx, &id, &ws, "one", "one\n");
    // a second commit that was never saved: main has it, the record does not
    let message = format!("add two\n\nStw-Id: {id}");
    let head = commit(&ws, "two", "two\n", &message);
    ff_main(&fx, &head);
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile", &id], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "skipped", "{doc}");
    assert_eq!(one["code"], "unsaved-work", "{doc}");
    assert_eq!(state(&fx), before);
    assert_eq!(status_of(&fx, &id), "open");
    assert!(ws.exists());
}

#[test]
fn uncommitted_files_of_the_worktree_block_the_change() {
    let (fx, _bare) = with_origin();
    let (id, ws) = start(&fx.path);
    let head = work(&fx, &id, &ws, "one", "one\n");
    ff_main(&fx, &head);
    fs::write(ws.join("scratch"), "not committed\n").unwrap();
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile", &id], 0);
    let one = row(&doc, &id);
    assert_eq!(one["state"], "skipped", "{doc}");
    assert_eq!(one["code"], "uncommitted-work", "{doc}");
    assert_eq!(state(&fx), before);
    assert!(ws.exists());
}

#[test]
fn an_old_twelve_character_record_is_read_and_never_written() {
    let (fx, _bare) = with_origin();
    // the record of an older version, with the work of its head already on main
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let old = "K7M39QW2X4TB";
    let meta = serde_json::json!({"schema": 1, "id": old, "facts": [
        {"k": "name", "at": 1, "v": "from an old version"},
        {"k": "status", "at": 1, "v": "open"},
        {"k": "base", "at": 1, "v": head, "why": "start", "rev": "HEAD"},
    ]});
    let file = fx.path.join(".git/record.json");
    fs::write(&file, meta.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    for (leaf, value) in [("head", &head), ("meta", &blob)] {
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/changes/{old}/{leaf}"),
                value,
            ],
        );
    }
    let before = state(&fx);
    let doc = json(&fx.path, &["reconcile"], 0);
    let one = row(&doc, "K7M39QW2X4TB0");
    assert_eq!(one["state"], "skipped", "{doc}");
    assert_eq!(one["code"], "legacy-id", "{doc}");
    assert_eq!(state(&fx), before);
}

#[test]
fn a_run_of_sync_reconciles_and_says_so_in_one_line() {
    let (fx, bare) = with_origin();
    let (id, ws) = start(&fx.path);
    let head = work(&fx, &id, &ws, "one", "one\n");
    ff_main(&fx, &head);
    let home = bare.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let run = |args: &[&str]| -> String {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &home)
            .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
            .args(args)
            .arg("--offline")
            .arg("--root")
            .arg(&fx.path)
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    };
    // a plan changes nothing
    let plan = run(&["sync", "--plan"]);
    assert!(!plan.contains("reconciled"), "{plan}");
    assert_eq!(status_of(&fx, &id), "open");
    let text = run(&["sync"]);
    assert!(text.contains("reconciled 1 changes"), "{text}");
    assert_eq!(status_of(&fx, &id), "landed");
    // sync sends nothing: the bare repository has only what was pushed before
    assert_eq!(
        git(bare.path(), &["-C", "origin.git", "rev-parse", "main"]),
        git(&fx.path, &["rev-parse", "origin/main"])
    );
}

#[test]
fn help_names_the_options() {
    let out = stw(&PathBuf::from("/"), &["reconcile", "--help"]);
    let text = String::from_utf8_lossy(&out.stdout);
    for word in ["--into", "--dry-run", "--json", "Stw-Id"] {
        assert!(text.contains(word), "{word}: {text}");
    }
}
