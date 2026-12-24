//! Which change a commit belongs to: the records first, the `Stw-Id` trailer only without them; and the commits a
//! record lists when its change lands.
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::change::{commit, fixture, git, json, record, start, stw};
use super::change_rebase::{repo, saved, upstream, FILE};
use crate::common::Fx;

fn closed(fx: &Fx, id: &str) -> Value {
    let blob = git(
        &fx.path,
        &["cat-file", "blob", &format!("refs/stw/recovery/{id}/meta")],
    );
    serde_json::from_str(&blob).unwrap()
}

fn facts<'a>(record: &'a Value, kind: &str) -> Vec<&'a Value> {
    record["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["k"] == kind)
        .collect()
}

fn landed(fx: &Fx, id: &str) -> Vec<String> {
    let record = closed(fx, id);
    let lists = facts(&record, "commits");
    assert_eq!(lists.len(), 1, "{record}");
    assert_eq!(lists[0]["target"], "refs/heads/main", "{record}");
    let mut out: Vec<String> = lists[0]["v"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

fn main_commits(fx: &Fx, count: usize) -> Vec<String> {
    let range = format!("main~{count}..main");
    let mut out: Vec<String> = git(&fx.path, &["rev-list", &range])
        .lines()
        .map(str::to_string)
        .collect();
    out.sort();
    out
}

/// Set the saved head as an old record would have it: without any `stw` in between.
fn set_head(fx: &Fx, id: &str, commit: &str) {
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/head"), commit],
    );
}

fn base_of(fx: &Fx, id: &str) -> String {
    let record = record(fx, id);
    facts(&record, "base").last().unwrap()["v"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Change the content of the head commit, its message stays.
fn amend(ws: &Path, file: &str, content: &str) {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["commit", "-qa", "--amend", "--no-edit"]);
}

fn message_of(fx: &Fx, commit: &str) -> String {
    git(&fx.path, &["log", "-1", "--format=%B", commit])
}

/// A commit with the tree of `ws` HEAD and the parent `parent`, made without moving any ref.
fn side_commit(ws: &Path, parent: &str, message: &str) -> String {
    let tree = git(ws, &["rev-parse", "HEAD^{tree}"]);
    git(ws, &["commit-tree", &tree, "-p", parent, "-m", message])
}

fn start_at(fx: &Fx, base: &str) -> (String, PathBuf) {
    let doc = json(&fx.path, &["start", "--name", "upper", "--base", base], 0);
    (
        doc["change"]["id"].as_str().unwrap().to_string(),
        PathBuf::from(doc["change"]["worktree"].as_str().unwrap()),
    )
}

#[test]
fn land_lists_the_numbers_the_commits_have_on_the_target() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    commit(&ws, "two", "2\n", "two");
    commit(&fx.path, "other", "o\n", "main moves");
    json(&fx.path, &["land", &id], 0);
    assert_eq!(landed(&fx, &id), main_commits(&fx, 2));
}

#[test]
fn a_stale_base_takes_no_commit_of_the_target_into_the_landed_list() {
    let fx = fixture();
    let below = git(&fx.path, &["rev-parse", "main"]);
    let main = commit(&fx.path, "other", "o\n", "main moves");
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let meta = record(&fx, &id).to_string().replace(&main, &below);
    let file = fx.path.join(".git/record.json");
    fs::write(&file, meta).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
    json(&fx.path, &["land", &id], 0);
    assert_eq!(landed(&fx, &id), main_commits(&fx, 1));
}

#[test]
fn reconcile_lists_the_commits_of_a_rebase_merge() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    let two = commit(&ws, "two", "2\n", "two");
    json(&fx.path, &["save", &id], 0);
    commit(&fx.path, "other", "o\n", "main moves");
    git(&fx.path, &["cherry-pick", &one, &two]);
    let doc = json(
        &fx.path,
        &["reconcile", &id, "--into", "refs/heads/main"],
        0,
    );
    assert_eq!(doc["reconciled"], 1, "{doc}");
    assert_eq!(landed(&fx, &id), main_commits(&fx, 2));
    let shown = json(&fx.path, &["show", &main_commits(&fx, 1)[0]], 0);
    assert_eq!(shown["change"]["id"], id.as_str(), "{shown}");
    assert!(shown.to_string().contains("\"record\""), "{shown}");
}

#[test]
fn reconcile_needs_no_line_on_a_commit_that_the_record_holds() {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = start(&fx.path);
    let lined = commit(&ws, "one", "1\n", "one");
    json(&fx.path, &["save", &id], 0);
    let tree = git(&ws, &["rev-parse", &format!("{lined}^{{tree}}")]);
    let plain = git(&ws, &["commit-tree", &tree, "-p", &main, "-m", "one"]);
    // the record of an older stw, which holds a commit without the line
    let meta = record(&fx, &id).to_string().replace(&lined, &plain);
    let file = fx.path.join(".git/record.json");
    fs::write(&file, meta).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
    set_head(&fx, &id, &plain);
    git(&ws, &["checkout", "-q", "--detach", &plain]);
    git(&ws, &["reflog", "expire", "--expire=all", "--all"]);
    // stw no longer remembers the head it wrote, so the moved ref is taken as saved
    fs::remove_file(fx.path.join(format!(".git/stw/changes/{id}.json"))).unwrap();
    commit(&fx.path, "other", "o\n", "main moves");
    // what a forge does: the same patch on the target, now with the line
    git(&fx.path, &["cherry-pick", &plain]);
    git(
        &fx.path,
        &[
            "commit",
            "-q",
            "--amend",
            "-m",
            &format!("one\n\nStw-Id: {id}"),
        ],
    );
    let doc = json(
        &fx.path,
        &["reconcile", &id, "--into", "refs/heads/main"],
        0,
    );
    assert_eq!(doc["reconciled"], 1, "{doc}");
    assert_eq!(landed(&fx, &id), main_commits(&fx, 1));
}

#[test]
fn the_commits_that_resolve_computes_are_the_changes_by_its_record() {
    let fx = repo();
    let first = FILE.replace("two", "mine");
    let (id, ws, _) = saved(&fx, "f", &first);
    commit(&ws, "other", "other\n", "Later");
    json(&ws, &["save", &id], 0);
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    json(&fx.path, &["rebase", &id], 0);
    json(&fx.path, &["resolve", &id], 0);
    fs::write(ws.join("f"), FILE.replace("two", "solved")).unwrap();
    json(&fx.path, &["resolve", &id, "--done"], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let made = git(&ws, &["rev-list", "main..HEAD"]);
    assert_eq!(made.lines().count(), 2, "{made}");
    for commit in made.lines() {
        let doc = json(&fx.path, &["show", commit], 0);
        assert_eq!(doc["change"]["id"], id.as_str(), "{doc}");
        assert_eq!(
            doc["lookup"]["via"],
            serde_json::json!(["record", "trailer"]),
            "{doc}"
        );
    }
    git(&fx.path, &["merge", "-q", "--ff-only", &head]);
    json(&fx.path, &["land", &id], 0);
    assert_eq!(landed(&fx, &id), main_commits(&fx, 2));
}

#[test]
fn a_landed_list_counts_before_the_saved_work_of_another_record() {
    let fx = fixture();
    let (first, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    let (stale, _) = start(&fx.path);
    json(&fx.path, &["land", &first], 0);
    let main = git(&fx.path, &["rev-parse", "main"]);
    // the other record walks main down to its old base and so lists the landed commit too
    set_head(&fx, &stale, &main);
    let shown = json(&fx.path, &["show", &main], 0);
    assert_eq!(shown["change"]["id"], first.as_str(), "{shown}");
}

#[test]
fn a_commit_without_a_line_that_a_lower_change_lists_is_its_work() {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (lower, lws) = start(&fx.path);
    let old = side_commit(&lws, &main, "lower, without a line");
    set_head(&fx, &lower, &old);
    let (upper, ws) = start_at(&fx, &old);
    commit(&ws, "c", "c\n", "upper");
    json(&fx.path, &["save", &upper], 0);
    // the lower change is amended, the upper one follows it
    let new = side_commit(&lws, &main, "lower, amended, without a line");
    set_head(&fx, &lower, &new);
    git(&ws, &["rebase", "-q", "--onto", &new, &old]);
    amend(&ws, "c", "c, changed\n");
    let doc = json(&fx.path, &["save", &upper], 0);
    assert_eq!(doc["stamped"].as_array().unwrap().len(), 0, "{doc}");
    assert_eq!(base_of(&fx, &upper), new, "{doc}");
    assert!(!message_of(&fx, &new).contains("Stw-Id"));
}

#[test]
fn a_saved_commit_stays_own_when_a_branch_holds_it_and_the_reflog_has_expired() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    commit(&ws, "two", "2\n", "two");
    json(&fx.path, &["save", &id], 0);
    let main = git(&fx.path, &["rev-parse", "main"]);
    let first = git(&ws, &["rev-parse", "HEAD^"]);
    let old = git(&ws, &["rev-parse", "HEAD"]);
    git(&fx.path, &["branch", "side", &first]);
    git(&ws, &["reflog", "expire", "--expire=all", "--all"]);
    // without the reflog the amend replaces nothing: two work heads, and `repair` judges the base again
    amend(&ws, "two", "2, changed\n");
    json(&fx.path, &["save", &id], 0);
    let doc = json(&fx.path, &["repair", &id, "--discard-head", &old], 0);
    // no older base is named: the commit that the branch holds is work of the change
    assert_eq!(doc["warnings"], serde_json::json!([]), "{doc}");
    assert_eq!(base_of(&fx, &id), main, "{doc}");
}

#[test]
fn a_commit_without_a_line_that_a_branch_holds_is_named_and_not_stamped() {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = start(&fx.path);
    let fetched = side_commit(&ws, &main, "made elsewhere");
    git(&fx.path, &["branch", "side", &fetched]);
    git(&ws, &["reset", "-q", "--hard", &fetched]);
    commit(&ws, "c", "c\n", "own");
    let doc = json(&fx.path, &["save", &id], 0);
    let warning = doc["warnings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["code"] == "commits-held-by-a-branch")
        .unwrap_or_else(|| panic!("{doc}"))
        .clone();
    assert_eq!(warning["commits"], serde_json::json!([fetched]), "{doc}");
    assert!(!message_of(&fx, &fetched).contains("Stw-Id"));
    let text = String::from_utf8(stw(&fx.path, &["save", &id]).stdout).unwrap();
    assert!(!text.contains("error"), "{text}");
}

/// Save own work, then rebase it onto `below`, which only `develop` has: does the recorded base move up to it?
fn moved_onto(fx: &Fx, ws: &Path, id: &str, below: &str) -> Value {
    commit(ws, "c", "c\n", "own");
    json(&fx.path, &["save", id], 0);
    git(&fx.path, &["update-ref", "refs/heads/develop", below]);
    let main = git(&fx.path, &["rev-parse", "main"]);
    git(ws, &["rebase", "-q", "--onto", below, &main]);
    amend(ws, "c", "c, changed\n");
    json(&fx.path, &["save", id], 0)
}

/// A commit with a new file on top of `parent`, made without moving any ref.
fn file_commit(fx: &Fx, parent: &str, message: &str) -> String {
    let main = git(&fx.path, &["rev-parse", "main"]);
    let made = commit(&fx.path, "below", "b\n", message);
    let tree = git(&fx.path, &["rev-parse", &format!("{made}^{{tree}}")]);
    git(&fx.path, &["reset", "-q", "--hard", &main]);
    git(
        &fx.path,
        &["commit-tree", &tree, "-p", parent, "-m", message],
    )
}

#[test]
fn a_foreign_line_that_no_saved_head_holds_keeps_the_base() {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = start(&fx.path);
    let foreign = file_commit(&fx, &main, "another\n\nStw-Id: ZZZZZZZZZZZZ");
    let doc = moved_onto(&fx, &ws, &id, &foreign);
    assert_eq!(base_of(&fx, &id), main, "{doc}");
}

#[test]
fn a_commit_without_a_line_that_a_saved_head_only_holds_keeps_the_base() {
    let fx = fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = start(&fx.path);
    let plain = file_commit(&fx, &main, "nobody's line");
    // another change holds it and does not list it: its base is that commit
    start_at(&fx, &plain);
    let doc = moved_onto(&fx, &ws, &id, &plain);
    assert_eq!(base_of(&fx, &id), main, "{doc}");
}
