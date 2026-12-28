//! The warning of `stw change save` when the recorded base no longer fits the work, in throwaway repositories.
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::change::{commit, fixture, git, json, record, start, stw};

/// A commit that carries the trailer of the change.
fn own(ws: &Path, id: &str, file: &str, content: &str, title: &str) -> String {
    commit(ws, file, content, &format!("{title}\n\nStw-Id: {id}"))
}

fn rewrite(ws: &Path, id: &str, file: &str, content: &str, title: &str) {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["add", "-A"]);
    git(
        ws,
        &[
            "commit",
            "-q",
            "--amend",
            "-m",
            &format!("{title}\n\nStw-Id: {id}"),
        ],
    );
}

fn codes(doc: &Value) -> Vec<String> {
    doc["data"]["items"][0]["changes"][0]["warnings"]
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

/// A merge above `main` that no branch holds: the line below the own commits has no single base, so a save does not
/// find one by itself.
fn merge_of_no_branch(repo: &Path) -> String {
    let main = git(repo, &["rev-parse", "main"]);
    let below = git(repo, &["rev-parse", "main^"]);
    commit(repo, "merged", "m\n", "content of the merge");
    let tree = git(repo, &["rev-parse", "HEAD^{tree}"]);
    git(repo, &["reset", "-q", "--hard", &main]);
    git(
        repo,
        &[
            "commit-tree",
            &tree,
            "-p",
            &main,
            "-p",
            &below,
            "-m",
            "merge",
        ],
    )
}

fn rebase_onto_merge(fx: &crate::common::Fx, ws: &Path) -> String {
    let main = git(&fx.path, &["rev-parse", "main"]);
    let onto = merge_of_no_branch(&fx.path);
    git(ws, &["rebase", "-q", "--onto", &onto, &main]);
    onto
}

/// Like `rebased_and_changed`, but the head alone does not show where the own work starts.
fn rebased_onto_a_merge_of_no_branch() -> (crate::common::Fx, String, PathBuf, String) {
    let fx = fixture();
    commit(&fx.path, "second", "s\n", "second");
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let onto = rebase_onto_merge(&fx, &ws);
    rewrite(&ws, &id, "one", "1, changed\n", "one");
    (fx, id, ws, onto)
}

fn base_why(fx: &crate::common::Fx, id: &str) -> Vec<(String, String)> {
    let meta = record(fx, id);
    meta["facts"]
        .as_array()
        .unwrap_or_else(|| panic!("no facts: {meta}"))
        .iter()
        .filter(|f| f["k"] == "base")
        .map(|f| {
            let text = |k: &str| f[k].as_str().unwrap_or_default().to_string();
            (text("v"), text("why"))
        })
        .collect()
}

#[test]
fn a_rewrite_after_a_rebase_records_the_new_base_itself() {
    let (fx, id, _ws, onto) = rebased_and_changed();
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        onto.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["stamped"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{doc}"
    );
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("{}^", first_of(&fx, &id))]
        ),
        onto
    );
    assert_eq!(
        base_why(&fx, &id).last().unwrap(),
        &(onto, "rewrite".to_string())
    );
}

#[test]
fn a_rewrite_onto_a_merge_of_no_branch_keeps_the_base_and_names_the_command() {
    let (fx, id, _ws, onto) = rebased_onto_a_merge_of_no_branch();
    let old = git(&fx.path, &["rev-parse", "main"]);
    let out = stw(&fx.path, &["save", &id]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("warning: the recorded base "), "{text}");
    assert!(
        text.contains(&format!("stw change save {id} --base {onto}")),
        "{text}"
    );
    assert_eq!(base_of(&fx, &id), old);
}

#[test]
fn a_backdated_change_keeps_its_ancestor_base_on_save() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let base_time = git(&fx.path, &["log", "-1", "--format=%ct", &base])
        .parse::<i64>()
        .unwrap();
    // Reflog entries carry the committer date: the automatic maintenance of Git (2.56: `reflog expire` after a commit)
    // would drop those of the backdated commits, and `save` would take the head for one that only moved there.
    git(&fx.path, &["config", "maintenance.auto", "false"]);
    git(&fx.path, &["config", "gc.auto", "0"]);
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "initial work");
    json(&fx.path, &["save", &id], 0);
    // Rewrite the Change into a long line whose timestamps are all three years older than its base.
    git(&ws, &["reset", "-q", "--hard", &base]);
    for n in 0..100 {
        fs::write(ws.join("one"), format!("work {n}\n")).unwrap();
        git(&ws, &["add", "one"]);
        let date = format!("@{} +0000", base_time - 3 * 365 * 86_400 + n);
        let out = std::process::Command::new("git")
            .current_dir(&ws)
            .env("GIT_AUTHOR_DATE", &date)
            .env("GIT_COMMITTER_DATE", &date)
            .args(["commit", "-qm", &format!("work {n}\n\nStw-Id: {id}")])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let head = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["merge-base", "--is-ancestor", &base, &head]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert!(
        !codes(&doc).contains(&"base-off-the-head".to_string()),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        base.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["after"],
        head.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["stamped"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{doc}"
    );
}

#[test]
fn save_base_leaves_no_warning() {
    let (fx, id, _ws, onto) = rebased_onto_a_merge_of_no_branch();
    let doc = json(&fx.path, &["save", &id, "--base", &onto], 0);
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        onto.as_str(),
        "{doc}"
    );
}

#[test]
fn the_usual_saves_have_no_warning() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    git(
        &ws,
        &[
            "commit",
            "-q",
            "--amend",
            "-m",
            &format!("one, reworded\n\nStw-Id: {id}"),
        ],
    );
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "amend",
        "{doc}"
    );
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rebase",
        "{doc}"
    );
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    rewrite(&ws, &id, "one", "1, changed\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "amend",
        "{doc}"
    );
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
}

#[test]
fn an_added_commit_makes_the_chain_unclear_and_gives_no_warning() {
    let fx = fixture();
    commit(&fx.path, "second", "s\n", "second");
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    rebase_onto_merge(&fx, &ws);
    own(&ws, &id, "two", "2\n", "two");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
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
    git(
        &pws,
        &[
            "commit",
            "-q",
            "--amend",
            "-m",
            &format!("parent\n\nStw-Id: {parent}"),
        ],
    );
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        amended.as_str(),
        "{doc}"
    );
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    let shown = json(&fx.path, &["show", &child], 0);
    let base = shown["data"]["change"]["base"]
        .as_str()
        .unwrap()
        .to_string();
    let head = shown["data"]["change"]["head"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(base, amended, "{shown}");
    assert!(
        is_ancestor(&fx, &base, &head),
        "the base {base} is no ancestor of {head}"
    );
    assert!(
        !is_ancestor(&fx, &first, &head),
        "the old base is off the head"
    );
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
    git(
        &pws,
        &[
            "commit",
            "-q",
            "--amend",
            "-m",
            &format!("parent\n\nStw-Id: {parent}"),
        ],
    );
    let amended = git(&pws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["save", &parent], 0);
    git(&cws, &["rebase", "-q", "--onto", &amended, &first]);
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    let shown = json(&fx.path, &["show", &child], 0);
    let head = shown["data"]["change"]["head"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(shown["data"]["change"]["base"], amended.as_str(), "{shown}");
    assert!(is_ancestor(&fx, &amended, &head), "{shown}");
}

/// A base that `--base` set below a commit of the change that `main` already has.
fn with_a_deeper_base() -> (crate::common::Fx, String, PathBuf, String) {
    let fx = fixture();
    let below = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    let landed = own(&ws, &id, "one", "1\n", "one");
    own(&ws, &id, "two", "2\n", "two");
    json(&fx.path, &["save", &id], 0);
    git(&fx.path, &["merge", "-q", "--ff-only", &landed]);
    json(&fx.path, &["save", &id, "--base", &below], 0);
    (fx, id, ws, below)
}

#[test]
fn a_plain_amend_does_not_move_the_base() {
    let (fx, id, ws, below) = with_a_deeper_base();
    rewrite(&ws, &id, "two", "2, changed\n", "two");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "amend",
        "{doc}"
    );
    assert_eq!(base_of(&fx, &id), below, "{doc}");
}

#[test]
fn a_plain_amend_does_not_correct_a_base_that_stayed_behind() {
    let (fx, id, ws, onto) = rebased_onto_a_merge_of_no_branch();
    json(&fx.path, &["save", &id], 0);
    let old = base_of(&fx, &id);
    // main has the merge now, so the head alone shows it
    git(&fx.path, &["reset", "-q", "--hard", &onto]);
    rewrite(&ws, &id, "one", "1, changed again\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "amend",
        "{doc}"
    );
    assert_eq!(base_of(&fx, &id), old, "{doc}");
}

#[test]
fn a_rebase_onto_new_ground_replaces_a_base_that_was_named() {
    let (fx, id, ws, _below) = with_a_deeper_base();
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    rewrite(&ws, &id, "two", "2, changed\n", "two");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(base_of(&fx, &id), onto, "{doc}");
}

#[test]
fn a_named_base_wins_over_the_one_of_the_head() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let landed = own(&ws, &id, "two", "2\n", "two");
    json(&fx.path, &["save", &id], 0);
    let below = git(&fx.path, &["rev-parse", "main"]);
    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    rewrite(&ws, &id, "two", "2, changed\n", "two");
    let doc = json(&fx.path, &["save", &id, "--base", &onto], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        onto.as_str(),
        "{doc}"
    );
    assert_ne!(below, onto);
    assert_ne!(landed, onto);
}

#[test]
fn a_new_base_that_carries_the_id_of_the_change_is_not_recorded() {
    let fx = fixture();
    let old = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(
        &fx.path,
        "moved",
        "m\n",
        &format!("picked into main\n\nStw-Id: {id}"),
    );
    git(&ws, &["rebase", "-q", &onto]);
    rewrite(&ws, &id, "one", "1, changed\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(base_of(&fx, &id), old, "{doc}");
}

#[test]
fn a_child_on_a_grown_parent_records_the_new_parent_head() {
    let fx = fixture();
    let (parent, pws) = start(&fx.path);
    let first = own(&pws, &parent, "p", "p\n", "parent");
    json(&fx.path, &["save", &parent], 0);
    let doc = json(&fx.path, &["start", "--name", "child", "--base", &first], 0);
    let child = doc["change"]["id"].as_str().unwrap().to_string();
    let cws = PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    own(&cws, &child, "c", "c\n", "child");
    json(&fx.path, &["save", &child], 0);
    let grown = own(&pws, &parent, "p2", "p2\n", "parent grows");
    json(&fx.path, &["save", &parent], 0);
    git(&cws, &["rebase", "-q", &grown]);
    rewrite(&cws, &child, "c", "c, changed\n", "child");
    json(&fx.path, &["save", &child], 0);
    assert_eq!(base_of(&fx, &child), grown);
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        onto.as_str(),
        "{doc}"
    );
}

#[test]
fn two_different_commits_are_paired_in_order() {
    let fx = fixture();
    commit(&fx.path, "second", "s\n", "second");
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "alpha");
    own(&ws, &id, "two", "2\n", "beta");
    json(&fx.path, &["save", &id], 0);
    let onto = rebase_onto_merge(&fx, &ws);
    rewrite(&ws, &id, "two", "2, changed\n", "beta");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(codes(&doc), ["base-older-than-first-parent"], "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["warnings"][0]["suggested_base"],
        onto.as_str(),
        "{doc}"
    );
}

#[test]
fn equal_titles_on_the_rewritten_commits_give_no_warning_even_with_a_clear_parent() {
    let fx = fixture();
    commit(&fx.path, "second", "s\n", "second");
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "wip");
    own(&ws, &id, "two", "2\n", "wip");
    json(&fx.path, &["save", &id], 0);
    rebase_onto_merge(&fx, &ws);
    rewrite(&ws, &id, "two", "2, changed\n", "wip");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
}

fn base_of(fx: &crate::common::Fx, id: &str) -> String {
    let shown = json(&fx.path, &["show", id], 0);
    shown["data"]["change"]["base"]
        .as_str()
        .unwrap()
        .to_string()
}

fn head_of(fx: &crate::common::Fx, id: &str) -> String {
    let shown = json(&fx.path, &["show", id], 0);
    shown["data"]["change"]["head"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn a_head_without_the_trailer_is_stamped_and_gets_the_base() {
    let (fx, child, cws, _first, amended) = stacked_on_an_amended_parent();
    fs::write(cws.join("plain"), "x\n").unwrap();
    git(&cws, &["add", "-A"]);
    git(
        &cws,
        &[
            "-c",
            "core.hooksPath=/nonexistent-hooks",
            "commit",
            "-q",
            "-m",
            "plain",
        ],
    );
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["stamped"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{doc}"
    );
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    assert_eq!(base_of(&fx, &child), amended);
    assert!(is_ancestor(&fx, &amended, &head_of(&fx, &child)));
    // two own commits above the base: the first one is the lower
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("{}^", first_of(&fx, &child))]
        ),
        amended
    );
}

#[test]
fn a_commit_with_a_new_parent_next_to_the_old_base_records_the_base() {
    let fx = fixture();
    let (parent, pws) = start(&fx.path);
    let first = own(&pws, &parent, "p", "p\n", "parent");
    json(&fx.path, &["save", &parent], 0);
    let doc = json(&fx.path, &["start", "--name", "child", "--base", &first], 0);
    let child = doc["change"]["id"].as_str().unwrap().to_string();
    let cws = PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    let below = git(&fx.path, &["rev-parse", &format!("{first}^")]);
    git(&cws, &["checkout", "-q", "--detach", &below]);
    own(&cws, &child, "c", "c\n", "child");
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "amend",
        "{doc}"
    );
    assert_eq!(base_of(&fx, &child), below);
}

#[test]
fn a_head_that_only_moved_there_keeps_the_base_and_says_nothing_is_written() {
    let (fx, child, cws, first, _amended) = stacked_on_an_amended_parent();
    let below = git(&fx.path, &["rev-parse", &format!("{first}^")]);
    let tree = git(&cws, &["rev-parse", "HEAD^{tree}"]);
    let made = git(
        &cws,
        &[
            "commit-tree",
            &tree,
            "-p",
            &below,
            "-m",
            &format!("made elsewhere\n\nStw-Id: {child}"),
        ],
    );
    git(&cws, &["checkout", "-q", "--detach", &made]);
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "move",
        "{doc}"
    );
    assert_eq!(codes(&doc), Vec::<String>::new(), "{doc}");
    assert_eq!(base_of(&fx, &child), first);
}

#[test]
fn a_merge_on_the_line_gives_no_base_and_a_warning() {
    let (fx, child, cws, first, amended) = stacked_on_an_amended_parent();
    rewrite(&cws, &child, "c", "c, changed\n", "child");
    let below = git(&fx.path, &["rev-parse", &format!("{first}^")]);
    let tree = git(&cws, &["rev-parse", "HEAD^{tree}"]);
    let side = git(&cws, &["commit-tree", &tree, "-p", &below, "-m", "side"]);
    git(
        &cws,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            &format!("merge\n\nStw-Id: {child}"),
            &side,
        ],
    );
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert!(
        codes(&doc).contains(&"base-off-the-head".to_string()),
        "{doc}"
    );
    assert_eq!(base_of(&fx, &child), first);
    assert_ne!(base_of(&fx, &child), amended);
}

#[test]
fn a_commit_of_another_change_below_the_own_commits_is_the_base() {
    let fx = fixture();
    let (parent, pws) = start(&fx.path);
    let first = own(&pws, &parent, "p", "p\n", "parent");
    json(&fx.path, &["save", &parent], 0);
    let doc = json(&fx.path, &["start", "--name", "child", "--base", &first], 0);
    let child = doc["change"]["id"].as_str().unwrap().to_string();
    let cws = PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    let below = git(&fx.path, &["rev-parse", &format!("{first}^")]);
    let tree = git(&cws, &["rev-parse", "HEAD^{tree}"]);
    let other = git(
        &cws,
        &[
            "commit-tree",
            &tree,
            "-p",
            &below,
            "-m",
            "another change\n\nStw-Id: ZZZZZZZZZZZZ",
        ],
    );
    git(&cws, &["checkout", "-q", "--detach", &other]);
    own(&cws, &child, "c", "c\n", "child");
    json(&fx.path, &["save", &child], 0);
    assert_eq!(base_of(&fx, &child), other);
}

/// A commit with the tree of `ws` HEAD and the parent `parent`, made without moving any ref.
fn side_commit(ws: &Path, parent: &str, message: &str) -> String {
    let tree = git(ws, &["rev-parse", "HEAD^{tree}"]);
    git(ws, &["commit-tree", &tree, "-p", parent, "-m", message])
}

fn message_of(fx: &crate::common::Fx, commit: &str) -> String {
    git(&fx.path, &["log", "-1", "--format=%B", commit])
}

/// A colleague's commit on `develop`, a Change started on it, and one own commit saved.
fn on_a_colleague_branch(remote_only: bool) -> (crate::common::Fx, String, PathBuf, String) {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "HEAD"]);
    let colleague = side_commit(&fx.path, &main, "colleague");
    let branch = if remote_only {
        "refs/remotes/origin/develop"
    } else {
        "refs/heads/develop"
    };
    git(&fx.path, &["update-ref", branch, &colleague]);
    let doc = json(
        &fx.path,
        &["start", "--name", "work", "--base", &colleague],
        0,
    );
    let id = doc["change"]["id"].as_str().unwrap().to_string();
    let ws = PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    own(&ws, &id, "c", "c\n", "own");
    json(&fx.path, &["save", &id], 0);
    (fx, id, ws, colleague)
}

#[test]
fn a_commit_of_a_side_branch_is_never_stamped_after_a_rewrite_that_leaves_the_base_off() {
    for remote_only in [false, true] {
        let (fx, id, ws, colleague) = on_a_colleague_branch(remote_only);
        let branch = if remote_only {
            "refs/remotes/origin/develop"
        } else {
            "refs/heads/develop"
        };
        let main = git(&fx.path, &["rev-parse", "main"]);
        let amended = side_commit(&fx.path, &main, "colleague, amended");
        git(&fx.path, &["update-ref", branch, &amended]);
        git(&ws, &["rebase", "-q", "--onto", &amended, &colleague]);
        rewrite(&ws, &id, "c", "c, changed\n", "own");
        let doc = json(&fx.path, &["save", &id], 0);
        assert_eq!(
            doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
            "{doc}"
        );
        assert_eq!(
            doc["data"]["items"][0]["changes"][0]["stamped"]
                .as_array()
                .unwrap()
                .len(),
            0,
            "{doc}"
        );
        assert_eq!(base_of(&fx, &id), amended, "{doc}");
        assert!(!message_of(&fx, &amended).contains("Stw-Id"));
    }
}

#[test]
fn a_commit_of_a_side_branch_is_never_stamped_after_a_plain_rebase() {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "c", "c\n", "own");
    json(&fx.path, &["save", &id], 0);
    let colleague = side_commit(&fx.path, &main, "colleague");
    git(&fx.path, &["update-ref", "refs/heads/develop", &colleague]);
    git(&ws, &["rebase", "-q", "--onto", &colleague, &main]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["stamped"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{doc}"
    );
    assert!(!message_of(&fx, &colleague).contains("Stw-Id"));
    assert_eq!(base_of(&fx, &id), colleague, "{doc}");
}

#[test]
fn a_head_that_main_has_is_no_own_work() {
    let (fx, child, cws, first, _amended) = stacked_on_an_amended_parent();
    rewrite(&cws, &child, "c", "c, changed\n", "child");
    let head = git(&cws, &["rev-parse", "HEAD"]);
    git(&fx.path, &["update-ref", "refs/remotes/origin/main", &head]);
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert!(
        codes(&doc).contains(&"base-off-the-head".to_string()),
        "{doc}"
    );
    assert_eq!(base_of(&fx, &child), first);
}

fn first_of(fx: &crate::common::Fx, id: &str) -> String {
    let shown = json(&fx.path, &["show", id], 0);
    let change = &shown["data"]["change"];
    let current = change["current"].as_str().unwrap();
    let patch = change["patch_sets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ps| ps["id"] == current)
        .unwrap();
    let base = change["base"].as_str().unwrap();
    let head = change["head"].as_str().unwrap();
    assert_eq!(patch["head"], head, "{shown}");
    let history = git(
        &fx.path,
        &["rev-list", "--reverse", &format!("{base}..{head}")],
    );
    let first = patch["commits"][0]["hash"].as_str().unwrap();
    assert_eq!(Some(first), history.lines().next(), "{shown}");
    first.to_string()
}

#[test]
fn the_first_commit_follows_the_base_that_a_rewrite_records() {
    let (fx, child, cws, first, amended) = stacked_on_an_amended_parent();
    let before = first_of(&fx, &child);
    rewrite(&cws, &child, "c", "c, changed\n", "child");
    json(&fx.path, &["save", &child], 0);
    let head = head_of(&fx, &child);
    let now = first_of(&fx, &child);
    assert_ne!(
        now, before,
        "the first commit is still the one below the old base"
    );
    assert!(
        is_ancestor(&fx, &amended, &now),
        "{now} does not stand on the new base"
    );
    assert!(
        is_ancestor(&fx, &now, &head),
        "{now} is no ancestor of {head}"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &format!("{now}^")]), amended);
    assert_ne!(first, amended);
}

/// The base stayed and the save names the one it did not take.
fn assert_held(fx: &crate::common::Fx, id: &str, doc: &Value, base: &str, not_taken: &str) {
    assert_eq!(codes(doc), ["base-older-than-first-parent"], "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["warnings"][0]["suggested_base"], not_taken,
        "{doc}"
    );
    let text = doc["data"]["items"][0]["changes"][0]["warnings"][0]["message"]
        .as_str()
        .unwrap();
    assert!(
        text.contains(&format!("stw change save {id} --base {not_taken}")),
        "{text}"
    );
    assert_eq!(base_of(fx, id), base, "{doc}");
}

#[test]
fn a_pull_onto_a_colleagues_commit_keeps_the_pushed_own_commits() {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = start(&fx.path);
    let pushed = own(&ws, &id, "x", "x\n", "x");
    json(&fx.path, &["save", &id], 0);
    let tree = git(&ws, &["rev-parse", "HEAD^{tree}"]);
    let theirs = git(&ws, &["commit-tree", &tree, "-p", &pushed, "-m", "theirs"]);
    git(
        &fx.path,
        &["update-ref", "refs/remotes/origin/topic", &theirs],
    );
    own(&ws, &id, "b", "b\n", "b");
    json(&fx.path, &["save", &id], 0);
    git(&ws, &["rebase", "-q", "refs/remotes/origin/topic"]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_held(&fx, &id, &doc, &main, &theirs);
}

#[test]
fn a_rebase_onto_a_change_stacked_on_own_work_keeps_that_work() {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = start(&fx.path);
    let first = own(&ws, &id, "x", "x\n", "x");
    json(&fx.path, &["save", &id], 0);
    let other = json(&fx.path, &["start", "--name", "other", "--base", &first], 0);
    let other_id = other["change"]["id"].as_str().unwrap().to_string();
    let other_ws = PathBuf::from(other["change"]["worktree"].as_str().unwrap());
    let stacked = own(&other_ws, &other_id, "s", "s\n", "stacked");
    json(&fx.path, &["save", &other_id], 0);
    own(&ws, &id, "b", "b\n", "b");
    json(&fx.path, &["save", &id], 0);
    git(&ws, &["rebase", "-q", "--onto", &stacked, &first]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_held(&fx, &id, &doc, &main, &stacked);
}

/// A change with one saved commit, rebased onto `onto` and changed at once.
fn moved_onto(fx: &crate::common::Fx, branch: &str) -> (String, Value, String) {
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "moved", "m\n", "moved on");
    git(&fx.path, &["update-ref", branch, &onto]);
    git(&fx.path, &["reset", "-q", "--hard", &main]);
    git(&ws, &["rebase", "-q", &onto]);
    rewrite(&ws, &id, "one", "1, changed\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    (id, doc, onto)
}

#[test]
fn a_commit_without_the_trailer_of_another_branch_is_not_dropped_silently() {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, doc, onto) = moved_onto(&fx, "refs/heads/develop");
    assert_held(&fx, &id, &doc, &main, &onto);
}

#[test]
fn a_rebase_onto_a_main_line_that_is_ahead_records_it() {
    for branch in ["refs/remotes/origin/main", "refs/heads/trunk"] {
        let fx = fixture();
        let (id, doc, onto) = moved_onto(&fx, branch);
        assert_eq!(codes(&doc), Vec::<String>::new(), "{branch}: {doc}");
        assert_eq!(base_of(&fx, &id), onto, "{branch}: {doc}");
    }
}

#[test]
fn a_return_onto_the_unchanged_base_records_it_again_and_no_other() {
    let fx = fixture();
    commit(&fx.path, "second", "s\n", "second");
    let second = git(&fx.path, &["rev-parse", "main"]);
    let main = commit(&fx.path, "third", "t\n", "third");
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    // a merge that has not `main` below it, so the base is off the head while the work stands on it
    let tree = git(&fx.path, &["rev-parse", "main^{tree}"]);
    let below = git(&fx.path, &["rev-parse", &format!("{second}^")]);
    let onto = git(
        &fx.path,
        &[
            "commit-tree",
            &tree,
            "-p",
            &second,
            "-p",
            &below,
            "-m",
            "merge",
        ],
    );
    git(&ws, &["rebase", "-q", "--onto", &onto, &main]);
    rewrite(&ws, &id, "one", "1, changed\n", "one");
    json(&fx.path, &["save", &id], 0);
    let mut facts = base_why(&fx, &id);
    git(&ws, &["rebase", "-q", "--onto", &main, &onto]);
    rewrite(&ws, &id, "one", "1, changed again\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    // the rewrite edges before it left readers without a base
    facts.push((main, "rewrite".to_string()));
    assert_eq!(base_why(&fx, &id), facts, "{doc}");
}

#[test]
fn a_base_off_the_head_does_not_drop_own_work_below_a_stacked_commit() {
    let fx = fixture();
    let (parent, pws) = start(&fx.path);
    let first = own(&pws, &parent, "p", "p\n", "parent");
    json(&fx.path, &["save", &parent], 0);
    let doc = json(&fx.path, &["start", "--name", "child", "--base", &first], 0);
    let child = doc["change"]["id"].as_str().unwrap().to_string();
    let cws = PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    let x = own(&cws, &child, "x", "x\n", "x");
    json(&fx.path, &["save", &child], 0);
    let doc = json(&fx.path, &["start", "--name", "other", "--base", &x], 0);
    let other = doc["change"]["id"].as_str().unwrap().to_string();
    let ows = PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    let stacked = own(&ows, &other, "s", "s\n", "stacked");
    json(&fx.path, &["save", &other], 0);
    let b = own(&cws, &child, "b", "b\n", "b");
    json(&fx.path, &["save", &child], 0);
    fs::write(pws.join("p"), "p, amended\n").unwrap();
    git(&pws, &["add", "-A"]);
    git(
        &pws,
        &[
            "commit",
            "-q",
            "--amend",
            "-m",
            &format!("parent\n\nStw-Id: {parent}"),
        ],
    );
    let amended = git(&pws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["save", &parent], 0);
    git(&cws, &["reset", "-q", "--hard", &amended]);
    git(&cws, &["cherry-pick", &x, &stacked, &b]);
    let not_taken = git(&cws, &["rev-parse", "HEAD^"]);
    let doc = json(&fx.path, &["save", &child], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(base_of(&fx, &child), first, "{doc}");
    assert!(
        codes(&doc).contains(&"base-older-than-first-parent".to_string()),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["warnings"][0]["suggested_base"],
        not_taken.as_str(),
        "{doc}"
    );
}

/// Two saved commits on `main`; `edit` rewrites them and the save must leave the base on `main`.
fn base_after(edit: impl Fn(&Path, &str)) {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "one");
    own(&ws, &id, "two", "2\n", "two");
    json(&fx.path, &["save", &id], 0);
    edit(&ws, &id);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(base_of(&fx, &id), main, "{doc}");
}

#[test]
fn a_dropped_commit_keeps_the_base() {
    base_after(|ws, _| {
        git(ws, &["rebase", "-q", "--onto", "HEAD~2", "HEAD~1"]);
    });
}

#[test]
fn reordered_commits_keep_the_base() {
    base_after(|ws, _| {
        let (one, two) = (
            git(ws, &["rev-parse", "HEAD~1"]),
            git(ws, &["rev-parse", "HEAD"]),
        );
        git(ws, &["reset", "-q", "--hard", "HEAD~2"]);
        git(ws, &["cherry-pick", &two, &one]);
    });
}

#[test]
fn an_inserted_commit_keeps_the_base() {
    base_after(|ws, id| {
        let two = git(ws, &["rev-parse", "HEAD"]);
        git(ws, &["reset", "-q", "--hard", "HEAD~1"]);
        own(ws, id, "between", "b\n", "between");
        git(ws, &["cherry-pick", &two]);
    });
}

#[test]
fn squashed_commits_keep_the_base() {
    base_after(|ws, id| {
        git(ws, &["reset", "-q", "--soft", "HEAD~2"]);
        git(
            ws,
            &["commit", "-q", "-m", &format!("both\n\nStw-Id: {id}")],
        );
    });
}

#[test]
fn a_merge_in_the_range_keeps_the_base() {
    base_after(|ws, id| {
        let tree = git(ws, &["rev-parse", "HEAD^{tree}"]);
        let message = format!("side\n\nStw-Id: {id}");
        let side = git(ws, &["commit-tree", &tree, "-p", "HEAD~2", "-m", &message]);
        let message = format!("merge\n\nStw-Id: {id}");
        git(ws, &["merge", "-q", "--no-ff", "-m", &message, &side]);
        own(ws, id, "after", "a\n", "after");
    });
}

#[test]
fn a_second_rebase_and_a_step_back_follow_the_work() {
    let (fx, id, ws, first) = rebased_and_changed();
    json(&fx.path, &["save", &id], 0);
    let second = commit(&fx.path, "moved2", "m2\n", "main moves again");
    git(&ws, &["rebase", "-q", &second]);
    rewrite(&ws, &id, "one", "1, again\n", "one");
    json(&fx.path, &["save", &id], 0);
    assert_eq!(base_of(&fx, &id), second);
    git(&ws, &["rebase", "-q", "--onto", &first, &second]);
    rewrite(&ws, &id, "one", "1, back\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(base_of(&fx, &id), first, "{doc}");
}

fn suggests_a_base(doc: &Value) -> bool {
    codes(doc)
        .iter()
        .any(|c| c == "base-older-than-first-parent")
}

/// The work again above `onto`: the two files with the given contents and titles.
fn recommit(ws: &Path, id: &str, onto: &str, work: [(&str, &str); 2]) {
    git(ws, &["reset", "-q", "--hard", onto]);
    own(ws, id, "one", work[0].0, work[0].1);
    own(ws, id, "two", work[1].0, work[1].1);
}

/// A title twice among the old or among the new commits alone: each side is enough to give no warning. Each pair
/// matches by its title or its patch.
#[test]
fn a_title_twice_on_one_side_only_gives_no_warning() {
    for (before, after) in [
        (["wip", "wip"], [("1, changed\n", "wip"), ("2\n", "beta")]),
        (["alpha", "wip"], [("1\n", "wip"), ("2, changed\n", "wip")]),
    ] {
        let fx = fixture();
        commit(&fx.path, "second", "s\n", "second");
        let (id, ws) = start(&fx.path);
        own(&ws, &id, "one", "1\n", before[0]);
        own(&ws, &id, "two", "2\n", before[1]);
        json(&fx.path, &["save", &id], 0);
        let onto = rebase_onto_merge(&fx, &ws);
        recommit(&ws, &id, &onto, after);
        let doc = json(&fx.path, &["save", &id], 0);
        assert_eq!(
            doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
            "{doc}"
        );
        assert!(!suggests_a_base(&doc), "{before:?} {doc}");
    }
}

/// A new own commit below the rewritten ones is the parent of the first of them that was saved before: no base.
#[test]
fn a_commit_of_the_change_is_never_suggested_as_its_base() {
    let fx = fixture();
    commit(&fx.path, "second", "s\n", "second");
    let (id, ws) = start(&fx.path);
    own(&ws, &id, "one", "1\n", "alpha");
    own(&ws, &id, "two", "2\n", "beta");
    json(&fx.path, &["save", &id], 0);
    rebase_onto_merge(&fx, &ws);
    let onto = git(&ws, &["rev-parse", "HEAD~2"]);
    git(&ws, &["reset", "-q", "--hard", &onto]);
    own(&ws, &id, "three", "3\n", "gamma");
    own(&ws, &id, "one", "1\n", "alpha");
    own(&ws, &id, "two", "2, changed\n", "beta");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert!(!suggests_a_base(&doc), "{doc}");
}
