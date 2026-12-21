//! `stw change save` adds the missing `Stw-Id` trailers to the commits of the open change; `prepare` and `land` refuse a
//! commit of the change without one.
use std::fs;
use std::path::Path;

use serde_json::Value;

use super::change::{commit, fixture, git, json, reference, start};
use crate::common::Fx;

/// A commit made with `git commit`: no trailer.
fn plain(ws: &Path, file: &str, message: &str) -> String {
    fs::write(ws.join(file), format!("{file}\n")).unwrap();
    git(ws, &["add", "-A"]);
    git(ws, &["commit", "-qm", message]);
    git(ws, &["rev-parse", "HEAD"])
}

fn trailers(ws: &Path, rev: &str, id: &str) -> usize {
    git(ws, &["log", "-1", "--format=%B", rev])
        .lines()
        .filter(|line| *line == format!("Stw-Id: {id}"))
        .count()
}

fn backups(fx: &Fx) -> String {
    git(
        &fx.path,
        &["for-each-ref", "--format=%(refname) %(objectname)", "refs/stw/backup"],
    )
}

fn oplog(fx: &Fx) -> String {
    fs::read_to_string(fx.path.join(".git/stw/oplog/refs.log")).unwrap_or_default()
}

fn refused(doc: &Value, code: &str) {
    assert_eq!(doc["error"]["code"], code, "{doc}");
}

#[test]
fn save_adds_missing_trailers_to_plain_git_commits() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let base = git(&ws, &["rev-parse", "HEAD"]);
    plain(&ws, "b", "one");
    let two = plain(&ws, "c", "two");
    let tree = git(&ws, &["rev-parse", &format!("{two}^{{tree}}")]);

    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    let head = doc["new_head"].as_str().unwrap().to_string();
    assert_ne!(head, two, "{doc}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(doc["change"]["head"], head.as_str(), "{doc}");
    assert_eq!(reference(&fx, &id, "head"), head);
    assert_eq!(git(&ws, &["rev-parse", &format!("{head}^{{tree}}")]), tree);
    assert_eq!(git(&ws, &["rev-parse", &format!("{head}~2")]), base);
    for rev in [head.clone(), format!("{head}~1")] {
        assert_eq!(trailers(&ws, &rev, &id), 1, "{rev}");
    }
    assert_eq!(git(&ws, &["log", "--format=%s", &format!("{base}..{head}")]), "two\none");
    assert_eq!(doc["stamped"].as_array().map(Vec::len), Some(2), "{doc}");
    json(&ws, &["check", "--base", &base], 0);
    // the backup ref holds the head before the rewrite; the op log names the move
    let backup = backups(&fx);
    assert!(backup.contains(&two), "{backup}");
    let log = oplog(&fx);
    assert!(log.contains(&head) && log.contains(&two), "{log}");
    // one work head: the rewrite replaced the old one
    let plan = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(plan["outcome"], "planned", "{plan}");
    let again = json(&fx.path, &["save", &id], 0);
    assert_eq!(again["outcome"], "unchanged", "{again}");
}

#[test]
fn save_rewrites_only_the_commits_that_lack_the_trailer() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "b", "b\n", "one");
    let two = plain(&ws, "c", "two");
    let doc = json(&fx.path, &["save", &id], 0);
    let head = doc["new_head"].as_str().unwrap();
    assert_ne!(head, two);
    assert_eq!(git(&ws, &["rev-parse", &format!("{head}~1")]), one);
    assert_eq!(trailers(&ws, head, &id), 1);
    assert_eq!(trailers(&ws, &one, &id), 1);
}

#[test]
fn save_refuses_a_foreign_trailer_and_writes_nothing() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let (other, _) = start(&fx.path);
    let foreign = plain(&ws, "b", &format!("one\n\nStw-Id: {other}"));
    let before = reference(&fx, &id, "head");
    let doc = json(&fx.path, &["save", &id], 1);
    refused(&doc, "invalid-change-trailer");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), foreign);
    assert_eq!(reference(&fx, &id, "head"), before);
    assert!(backups(&fx).is_empty());
}

#[test]
fn repeated_lines_of_the_own_id_stay_allowed() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let squashed = plain(&ws, "b", &format!("one\n\nStw-Id: {id}\nStw-Id: {id}"));
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["new_head"], squashed.as_str(), "{doc}");
    assert!(backups(&fx).is_empty());
    let plan = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(plan["outcome"], "planned", "{plan}");
}

#[test]
fn land_refuses_a_foreign_trailer_and_names_the_fix() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let (other, _) = start(&fx.path);
    let foreign = plain(&ws, "b", &format!("one\n\nStw-Id: {other}"));
    let main = git(&fx.path, &["rev-parse", "main"]);
    let doc = json(&fx.path, &["land", &id], 1);
    refused(&doc, "foreign-change-trailer");
    assert!(doc["error"]["next"].as_str().is_some_and(|n| n.starts_with("stw change")), "{doc}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), foreign);
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), main);
}

#[test]
fn save_leaves_commits_outside_the_change_alone() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let landed = commit(&fx.path, "other", "o\n", "landed without a trailer");
    plain(&ws, "b", "own");
    git(&ws, &["rebase", "-q", "main"]);
    let doc = json(&fx.path, &["save", &id], 0);
    let head = doc["new_head"].as_str().unwrap();
    assert_eq!(git(&ws, &["rev-parse", &format!("{head}~1")]), landed);
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), landed);
    assert_eq!(trailers(&ws, head, &id), 1);
    assert_eq!(trailers(&ws, &landed, &id), 0);
    assert_eq!(
        git(&ws, &["log", "-1", "--format=%s", &landed]),
        "landed without a trailer"
    );
}

#[test]
fn save_dry_run_plans_the_stamp_and_writes_nothing() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let one = plain(&ws, "b", "one");
    let before = reference(&fx, &id, "head");
    let doc = json(&fx.path, &["save", &id, "--dry-run"], 0);
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(doc["stamped"].as_array().map(Vec::len), Some(1), "{doc}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
    assert_eq!(reference(&fx, &id, "head"), before);
    assert!(backups(&fx).is_empty());
    assert!(oplog(&fx).is_empty());
}

#[test]
fn save_base_refuses_a_commit_without_trailer_and_names_save() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let base = git(&ws, &["rev-parse", "HEAD"]);
    plain(&ws, "b", "one");
    let doc = json(&fx.path, &["save", &id, "--base", &base], 1);
    refused(&doc, "base-foreign-commit");
    assert_eq!(doc["error"]["next"], format!("stw change save {id}"), "{doc}");
    json(&fx.path, &["save", &id], 0);
    json(&fx.path, &["save", &id, "--base", &base], 0);
}

#[test]
fn land_refuses_a_commit_without_trailer_and_names_save() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let one = plain(&ws, "b", "one");
    let main = git(&fx.path, &["rev-parse", "main"]);
    // a dry run saves nothing; a worktree with a stray file is not saved first (S1)
    fs::write(ws.join("stray"), "x\n").unwrap();
    for args in [vec!["land", id.as_str(), "--dry-run"], vec!["land", id.as_str()]] {
        let doc = json(&fx.path, &args, 1);
        refused(&doc, "missing-change-trailer");
        assert_eq!(doc["error"]["next"], format!("stw change save {id}"), "{doc}");
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
        assert_eq!(git(&fx.path, &["rev-parse", "main"]), main);
    }
    fs::remove_file(ws.join("stray")).unwrap();
    let dry = json(&fx.path, &["land", &id, "--dry-run"], 1);
    refused(&dry, "missing-change-trailer");
    json(&fx.path, &["save", &id], 0);
    json(&fx.path, &["land", &id], 0);
}

#[test]
fn land_of_a_clean_worktree_stamps_by_the_auto_save_and_lands() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let one = plain(&ws, "b", "one");
    let doc = json(&fx.path, &["land", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(doc["auto_save"]["previous_head"].as_str().map(str::len), Some(40), "{doc}");
    let landed = git(&fx.path, &["rev-parse", "main"]);
    assert_ne!(landed, one);
    assert_eq!(trailers(&fx.path, &landed, &id), 1);
}

#[test]
fn prepare_refuses_a_saved_head_without_trailer_and_names_save() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, "b", "b\n", "one");
    json(&fx.path, &["save", &id], 0);
    // a head as an older stw saved it: the same tree, no trailer
    let tree = format!("{head}^{{tree}}");
    let parent = format!("{head}^");
    let bare = git(&ws, &["commit-tree", &tree, "-p", &parent, "-m", "one"]);
    git(&fx.path, &["update-ref", &format!("refs/stw/changes/{id}/head"), &bare]);
    git(&ws, &["checkout", "-q", "--detach", &bare]);
    let target = git(&fx.path, &["rev-parse", "main"]);
    let doc = json(
        &fx.path,
        &[
            "prepare",
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            &bare,
            "--expect-target",
            &target,
        ],
        1,
    );
    refused(&doc, "missing-change-trailer");
    assert_eq!(doc["error"]["next"], format!("stw change save {id}"), "{doc}");
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), target);
}

#[test]
fn prepare_refuses_a_saved_head_with_a_foreign_trailer() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let (other, _) = start(&fx.path);
    let head = commit(&ws, "b", "b\n", "one");
    json(&fx.path, &["save", &id], 0);
    let tree = format!("{head}^{{tree}}");
    let parent = format!("{head}^");
    let bare = git(
        &ws,
        &["commit-tree", &tree, "-p", &parent, "-m", &format!("one\n\nStw-Id: {other}")],
    );
    git(&fx.path, &["update-ref", &format!("refs/stw/changes/{id}/head"), &bare]);
    git(&ws, &["checkout", "-q", "--detach", &bare]);
    let target = git(&fx.path, &["rev-parse", "main"]);
    let doc = json(
        &fx.path,
        &["prepare", &id, "--into", "refs/heads/main", "--expect-head", &bare, "--expect-target", &target],
        1,
    );
    refused(&doc, "foreign-change-trailer");
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), target);
}

/// Refs that point at an own commit, as a branch of the owner or `publish` leaves them.
const POINTERS: [&str; 2] = ["refs/heads/keep", "refs/remotes/origin/fix"];

#[test]
fn a_ref_on_the_tip_does_not_keep_save_from_adding_the_trailer() {
    for pointer in POINTERS {
        let fx = fixture();
        let (id, ws) = start(&fx.path);
        let one = plain(&ws, "b", "one");
        git(&fx.path, &["update-ref", pointer, &one]);
        let doc = json(&fx.path, &["save", &id], 0);
        let head = doc["new_head"].as_str().unwrap();
        assert_ne!(head, one, "{pointer}: {doc}");
        assert_eq!(trailers(&ws, head, &id), 1, "{pointer}");
        // the ref keeps the old commit: a published change pushes the new head with its lease
        assert_eq!(git(&fx.path, &["rev-parse", pointer]), one);
    }
}

#[test]
fn land_and_prepare_refuse_a_commit_without_trailer_that_a_ref_points_at() {
    for pointer in POINTERS {
        let fx = fixture();
        let (id, ws) = start(&fx.path);
        let one = plain(&ws, "b", "one");
        // a stray file keeps the auto-save of land (S1) from stamping the commit
        fs::write(ws.join("stray"), "x\n").unwrap();
        git(&fx.path, &["update-ref", pointer, &one]);
        let main = git(&fx.path, &["rev-parse", "main"]);
        let doc = json(&fx.path, &["land", &id], 1);
        refused(&doc, "missing-change-trailer");
        assert_eq!(doc["error"]["next"], format!("stw change save {id}"), "{doc}");
        assert_eq!(git(&fx.path, &["rev-parse", "main"]), main);
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), one);
    }
}

/// A change whose 13-character id ends in `0`: only such an id has a 12-character legacy trailer line.
fn start_ending_in_zero(fx: &Fx) -> (String, std::path::PathBuf) {
    for _ in 0..600 {
        let (id, ws) = start(&fx.path);
        if id.ends_with('0') {
            return (id, ws);
        }
        json(&fx.path, &["abandon", &id], 0);
    }
    panic!("no id ending in 0 in 600 starts");
}

#[test]
fn the_legacy_12_character_line_of_the_own_change_is_accepted_by_save_and_land() {
    let fx = fixture();
    let (id, ws) = start_ending_in_zero(&fx);
    let legacy = &id[..12];
    let old = plain(&ws, "b", &format!("one\n\nStw-Id: {legacy}"));
    let both = plain(&ws, "c", &format!("two\n\nStw-Id: {legacy}\nStw-Id: {id}"));
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(doc["new_head"], both.as_str(), "{doc}");
    assert_eq!(git(&ws, &["rev-parse", &format!("{both}~1")]), old);
    assert!(backups(&fx).is_empty(), "nothing is stamped");
    let plan = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(plan["outcome"], "planned", "{plan}");
}

#[test]
fn the_legacy_12_character_line_of_another_change_is_refused() {
    let fx = fixture();
    let (id, ws) = start_ending_in_zero(&fx);
    let (other, _) = start(&fx.path);
    let foreign = plain(&ws, "b", &format!("one\n\nStw-Id: {}", &other[..12]));
    let doc = json(&fx.path, &["save", &id], 1);
    refused(&doc, "invalid-change-trailer");
    assert!(backups(&fx).is_empty());
    let doc = json(&fx.path, &["land", &id], 1);
    refused(&doc, "foreign-change-trailer");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), foreign);
}
