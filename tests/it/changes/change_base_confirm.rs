//! A `rewrite` edge is followed by a base fact where the recorded base still bounds the work: readers do not assume the
//! old base behind such an edge. In throwaway repositories.
use std::path::Path;

use serde_json::Value;

use super::change::{
    commit, fake_git, fixture, gcommit, git, json, json_with_path, record, start, state,
};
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
    assert_eq!(
        planned["data"]["items"][0]["changes"][0]["recorded_base"],
        base.as_str(),
        "{planned}"
    );
    assert_eq!(state(&fx), before);
    let doc: Value = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["recorded_base"],
        base.as_str(),
        "{doc}"
    );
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
    assert_eq!(
        planned["data"]["items"][0]["changes"][0]["recorded_base"],
        base.as_str(),
        "{planned}"
    );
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "amend",
        "{doc}"
    );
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["base"],
        base.as_str(),
        "{doc}"
    );
    assert_eq!(last(&fx, &id), "edge rewrite");
}

#[test]
fn a_merge_leaves_the_base_unconfirmed_and_save_base_records_it() {
    use super::local_review_autocarry::review;
    let (fx, id, ws, base) = two_commits();
    review(&fx.path, "terra-1", &["start", &id], 0);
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(last(&fx, &id), "edge rewrite");
    let tip = git(&ws, &["rev-parse", "HEAD"]);
    let vote = ["post", "--head", &tip, "--vote", "Code-Review=+1"];
    let refused = review(&fx.path, "sol-1", &vote, 1);
    assert_eq!(refused["code"], "unknown-base");
    let hint = format!("stw review start {id} --ps 2 --base REV");
    assert_eq!(refused["next"], hint);
    assert!(
        refused["message"].as_str().unwrap().contains(&hint),
        "{refused}"
    );
    let doc = json(&fx.path, &["save", &id, "--base", &base], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    review(&fx.path, "sol-1", &vote, 0);
    assert_eq!(last(&fx, &id), format!("base explicit {base}"));
    let again = json(&fx.path, &["save", &id, "--base", &base], 0);
    assert_eq!(again["outcome"], "ok", "{again}");
}

/// A clone, with the remote `upstream`, of a repository whose default branch is `trunk`.
fn trunk_clone() -> (crate::common::Fx, std::path::PathBuf) {
    let fx = fixture();
    git(&fx.path, &["branch", "-m", "trunk"]);
    let clone = fx.path.join("clone");
    git(
        &fx.path,
        &[
            "clone",
            "-q",
            "-o",
            "upstream",
            ".",
            clone.to_str().unwrap(),
        ],
    );
    git(&clone, &["config", "user.name", "T"]);
    git(&clone, &["config", "user.email", "t@example.com"]);
    (fx, clone)
}

fn facts_of(repo: &Path, id: &str) -> Vec<String> {
    let blob = git(
        repo,
        &["cat-file", "blob", &format!("refs/stw/changes/{id}/meta")],
    );
    let meta: Value = serde_json::from_str(&blob).unwrap();
    meta["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["k"] == "edge" || f["k"] == "base")
        .map(|f| format!("{} {}", f["k"].as_str().unwrap(), f["kind"]))
        .collect()
}

/// Two more commits on top of `onto` (the landed one), saved and squashed into one.
fn squash_above(repo: &Path, ws: &Path, id: &str, onto: &str) {
    commit(ws, "two", "2\n", "two");
    commit(ws, "three", "3\n", "three");
    json(repo, &["save", id], 0);
    squash(ws, id, onto);
    let doc = json(repo, &["save", id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(
        facts_of(repo, id).pop().unwrap(),
        "edge \"rewrite\"",
        "a landed commit lies above the recorded base"
    );
}

#[test]
fn a_commit_that_landed_on_trunk_is_not_confirmed_above_the_base() {
    let (_fx, repo) = trunk_clone();
    let (id, ws) = start(&repo);
    let landed = commit(&ws, "one", "1\n", "one");
    json(&repo, &["save", &id], 0);
    json(&repo, &["land", &id, "--into", "trunk"], 0);
    json(&repo, &["reopen", &id], 0);
    squash_above(&repo, &ws, &id, &landed);
}

#[test]
fn a_commit_on_the_default_branch_of_the_remote_is_not_confirmed_above_the_base() {
    let (_fx, repo) = trunk_clone();
    let (id, ws) = start(&repo);
    let landed = commit(&ws, "one", "1\n", "one");
    json(&repo, &["save", &id], 0);
    // landed elsewhere and fetched: no record says so
    git(
        &repo,
        &["update-ref", "refs/remotes/upstream/trunk", &landed],
    );
    squash_above(&repo, &ws, &id, &landed);
}

/// Every commit above the base is checked without a git process of its own.
#[test]
fn the_check_runs_no_git_per_commit() {
    let (fx, id, ws, base) = two_commits();
    squash(&ws, &id, &base);
    let shim = tempfile::tempdir().unwrap();
    let calls = shim.path().join("calls");
    let body = format!(
        "case \"$*\" in *interpret-trailers*) echo >>'{}';; esac",
        calls.display()
    );
    let path = fake_git(shim.path(), &body);
    let doc = json_with_path(&fx.path, &["save", &id, "--dry-run"], &path, 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["recorded_base"],
        base.as_str(),
        "{doc}"
    );
    assert!(!calls.exists(), "{:?}", std::fs::read_to_string(&calls));
}

#[test]
fn a_commit_with_the_id_that_another_branch_holds_is_not_confirmed() {
    let (fx, id, ws, base) = two_commits();
    // made in the main checkout, so it is not this worktree's, though it names the Change
    git(&fx.path, &["switch", "-qc", "topic"]);
    let theirs = gcommit(
        &fx.path,
        "theirs",
        "t\n",
        &format!("copied\n\nStw-Id: {id}"),
    );
    git(&fx.path, &["switch", "-q", "main"]);
    git(&ws, &["rebase", "-q", "--onto", &theirs, &base]);
    squash(&ws, &id, &theirs);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(last(&fx, &id), "edge rewrite");
}

#[test]
fn a_commit_without_the_id_is_not_confirmed_when_nothing_stamps_it() {
    let (fx, id, ws, base) = two_commits();
    git(&ws, &["reset", "-q", "--soft", &base]);
    git(&ws, &["commit", "-qm", "squashed without a trailer"]);
    // closing records the edge and stamps nothing
    json(&fx.path, &["abandon", &id], 0);
    let blob = git(
        &fx.path,
        &["cat-file", "blob", &format!("refs/stw/recovery/{id}/meta")],
    );
    let meta: Value = serde_json::from_str(&blob).unwrap();
    let facts = meta["facts"].as_array().unwrap();
    assert!(facts.iter().any(|f| f["kind"] == "rewrite"), "{meta}");
    assert!(!facts.iter().any(|f| f["why"] == "rewrite"), "{meta}");
}

#[test]
fn current_marker_does_not_confirm_a_new_merge() {
    use super::local_review_autocarry::review;
    let (fx, id, ws, base) = two_commits();
    let first = git(&ws, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let target = commit(&fx.path, "upstream", "new base\n", "feat: upstream");
    git(&ws, &["rebase", "-q", "--onto", &target, &base]);
    json(&ws, &["save", &id, "--base", &target], 0);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", &first]);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{id}/head"),
            &first,
            &latest,
        ],
    );
    let local = fx.path.join(format!(".git/stw/changes/{id}.json"));
    let mut lease: Value = serde_json::from_slice(&std::fs::read(&local).unwrap()).unwrap();
    lease["saved_head"] = serde_json::json!(first);
    std::fs::write(local, serde_json::to_vec(&lease).unwrap()).unwrap();
    let mut doc = record(&fx, &id);
    doc["current"] = serde_json::json!(1);
    let file = fx.path.join("selected-record.json");
    std::fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
    std::fs::remove_file(file).unwrap();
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
    json(&fx.path, &["save", &id], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["base"], base, "{shown}");
    let tip = git(&ws, &["rev-parse", "HEAD"]);
    let refused = review(
        &fx.path,
        "sol-1",
        &["post", "--head", &tip, "--vote", "Code-Review=+1"],
        1,
    );
    assert_eq!(refused["code"], "unknown-base", "{refused}");
}

#[test]
fn current_marker_confirms_a_rewrite_on_the_selected_base() {
    use super::local_review_autocarry::review;
    let (fx, id, ws, base) = two_commits();
    let first = git(&ws, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let target = commit(&fx.path, "upstream", "new base\n", "feat: upstream");
    git(&ws, &["rebase", "-q", "--onto", &target, &base]);
    json(&ws, &["save", &id, "--base", &target], 0);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", &first]);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{id}/head"),
            &first,
            &latest,
        ],
    );
    let local = fx.path.join(format!(".git/stw/changes/{id}.json"));
    let mut lease: Value = serde_json::from_slice(&std::fs::read(&local).unwrap()).unwrap();
    lease["saved_head"] = serde_json::json!(first);
    std::fs::write(local, serde_json::to_vec(&lease).unwrap()).unwrap();
    let mut doc = record(&fx, &id);
    doc["current"] = serde_json::json!(1);
    let file = fx.path.join("selected-record.json");
    std::fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
    std::fs::remove_file(file).unwrap();
    squash(&ws, &id, &base);
    json(&fx.path, &["save", &id], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["base"], base, "{shown}");
    let tip = git(&ws, &["rev-parse", "HEAD"]);
    let posted = review(
        &fx.path,
        "sol-1",
        &["post", "--head", &tip, "--vote", "Code-Review=+1"],
        0,
    );
    assert_eq!(posted["entry"]["base"], base, "{posted}");
}
