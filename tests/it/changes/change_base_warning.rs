//! The warning of `stw change save` when the recorded base no longer fits the work, in throwaway repositories.
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::change::{commit, fixture, git, json, start, stw};

/// A commit that carries the trailer of the change.
fn own(ws: &Path, id: &str, file: &str, content: &str, title: &str) -> String {
    commit(ws, file, content, &format!("{title}\n\nStw-Id: {id}"))
}

fn rewrite(ws: &Path, id: &str, file: &str, content: &str, title: &str) {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["add", "-A"]);
    git(
        ws,
        &["commit", "-q", "--amend", "-m", &format!("{title}\n\nStw-Id: {id}")],
    );
}

fn codes(doc: &Value) -> Vec<String> {
    doc["warnings"]
        .as_array()
        .unwrap_or_else(|| panic!("no warnings field: {doc}"))
        .iter()
        .map(|w| w["code"].as_str().unwrap().to_string())
        .collect()
}

/// A change with one saved commit, main moved on and the work rebased onto it and changed at once.
fn rebased_and_changed() -> (crate::common::Fx, String, PathBuf, String) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    rewrite(&ws, &id, "one", "1, changed\n", "one");
    (fx, id, ws, onto)
}

#[test]
fn a_rewrite_after_a_rebase_names_the_base_to_record() {
    let (fx, id, _ws, onto) = rebased_and_changed();
    let old = git(&fx.path, &["rev-parse", &format!("{onto}^")]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    assert_eq!(codes(&doc), ["base-older-than-first-parent"], "{doc}");
    assert_eq!(doc["warnings"][0]["suggested_base"], onto.as_str(), "{doc}");
    assert_eq!(doc["change"]["base"], old.as_str(), "{doc}");
}

#[test]
fn the_text_names_the_command_with_the_full_base() {
    let (fx, id, _ws, onto) = rebased_and_changed();
    let out = stw(&fx.path, &["save", &id]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains(&format!("warning: the recorded base ")),
        "{text}"
    );
    assert!(
        text.contains(&format!("stw change save {id} --base {onto}")),
        "{text}"
    );
}

#[test]
fn save_base_leaves_no_warning() {
    let (fx, id, _ws, onto) = rebased_and_changed();
    let doc = json(&fx.path, &["save", &id, "--base", &onto], 0);
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    assert_eq!(doc["change"]["base"], onto.as_str(), "{doc}");
}

#[test]
fn the_usual_saves_have_no_warning() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    git(&ws, &["commit", "-q", "--amend", "-m", &format!("one, reworded\n\nStw-Id: {id}")]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "amend", "{doc}");
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "rebase", "{doc}");
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    rewrite(&ws, &id, "one", "1, changed\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "amend", "{doc}");
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
}

#[test]
fn an_added_commit_makes_the_chain_unclear_and_gives_no_warning() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    own(&ws, &id, "two", "2\n", "two");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
}

/// A parent Change with one commit, a child stacked on it with one commit, both saved; then the parent is
/// amended and saved, and the child is rebased onto the amended parent. Returns the fixture, the child, its
/// worktree and the amended parent commit.
fn stacked_on_an_amended_parent() -> (crate::common::Fx, String, PathBuf, String, String) {
    let fx = fixture();
    let (parent, pws) = start(&fx.path);
    let first = own(&pws, &parent, "p", "p\n", "parent");
    json(&fx.path, &["save", &parent], 0);
    let doc = json(&fx.path, &["start", "--name", "child", "--base", &first], 0);
    let child = doc["change"]["id"].as_str().unwrap().to_string();
    let cws = PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    own(&cws, &child, "c", "c\n", "child");
    json(&fx.path, &["save", &child], 0);
    fs::write(pws.join("p"), "p, amended\n").unwrap();
    git(&pws, &["add", "-A"]);
    git(&pws, &["commit", "-q", "--amend", "-m", &format!("parent\n\nStw-Id: {parent}")]);
    let amended = git(&pws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["save", &parent], 0);
    git(&cws, &["rebase", "-q", "--onto", &amended, &first]);
    (fx, child, cws, first, amended)
}

fn is_ancestor(fx: &crate::common::Fx, older: &str, newer: &str) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(&fx.path)
        .args(["merge-base", "--is-ancestor", older, newer])
        .status()
        .unwrap()
        .success()
}

#[test]
fn a_rewrite_that_leaves_the_base_off_the_head_records_the_base_in_the_same_save() {
    let (fx, child, cws, first, amended) = stacked_on_an_amended_parent();
    rewrite(&cws, &child, "c", "c, changed\n", "child");
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    assert_eq!(doc["change"]["base"], amended.as_str(), "{doc}");
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    let shown = json(&fx.path, &["show", &child], 0);
    let base = shown["change"]["base"].as_str().unwrap().to_string();
    let head = shown["change"]["head"].as_str().unwrap().to_string();
    assert_eq!(base, amended, "{shown}");
    assert!(is_ancestor(&fx, &base, &head), "the base {base} is no ancestor of {head}");
    assert!(!is_ancestor(&fx, &first, &head), "the old base is off the head");
}

#[test]
fn a_rebase_before_the_first_save_records_the_base_of_the_head() {
    let fx = fixture();
    let (parent, pws) = start(&fx.path);
    let first = own(&pws, &parent, "p", "p\n", "parent");
    json(&fx.path, &["save", &parent], 0);
    let doc = json(&fx.path, &["start", "--name", "child", "--base", &first], 0);
    let child = doc["change"]["id"].as_str().unwrap().to_string();
    let cws = PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    own(&cws, &child, "c", "c\n", "child");
    fs::write(pws.join("p"), "p, amended\n").unwrap();
    git(&pws, &["add", "-A"]);
    git(&pws, &["commit", "-q", "--amend", "-m", &format!("parent\n\nStw-Id: {parent}")]);
    let amended = git(&pws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["save", &parent], 0);
    git(&cws, &["rebase", "-q", "--onto", &amended, &first]);
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    let shown = json(&fx.path, &["show", &child], 0);
    let head = shown["change"]["head"].as_str().unwrap().to_string();
    assert_eq!(shown["change"]["base"], amended.as_str(), "{shown}");
    assert!(is_ancestor(&fx, &amended, &head), "{shown}");
}

#[test]
fn a_rewrite_whose_base_is_still_on_the_head_keeps_it() {
    let (fx, id, _ws, onto) = rebased_and_changed();
    let old = git(&fx.path, &["rev-parse", &format!("{onto}^")]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    assert_eq!(doc["change"]["base"], old.as_str(), "{doc}");
}

#[test]
fn equal_titles_make_the_pairing_unclear_and_give_no_warning() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "wip");
    own(&ws, &id, "two", "2\n", "wip");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    own(&ws, &id, "three", "3\n", "wip");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "rewrite", "{doc}");
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
}

#[test]
fn two_different_commits_are_paired_in_order() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "alpha");
    own(&ws, &id, "two", "2\n", "beta");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    rewrite(&ws, &id, "two", "2, changed\n", "beta");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(codes(&doc), ["base-older-than-first-parent"], "{doc}");
    assert_eq!(doc["warnings"][0]["suggested_base"], onto.as_str(), "{doc}");
}

#[test]
fn equal_titles_on_the_rewritten_commits_give_no_warning_even_with_a_clear_parent() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "wip");
    own(&ws, &id, "two", "2\n", "wip");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    rewrite(&ws, &id, "two", "2, changed\n", "wip");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
}
