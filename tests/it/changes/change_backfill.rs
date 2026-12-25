//! `stw change backfill-records`: the plan for the landed lists that old records lack. Nothing is written.
use std::collections::BTreeSet;
use std::fs;

use serde_json::{json, Value};

use super::change::{commit, fixture, gcommit, git, json as change, start};
use crate::common::Fx;

fn id(n: usize) -> String {
    format!("G{n:012}")
}

fn head(fx: &Fx) -> String {
    git(&fx.path, &["rev-parse", "HEAD"])
}

/// A commit in the main work tree with this message.
fn on_main(fx: &Fx, file: &str, message: &str) -> String {
    gcommit(&fx.path, file, message, message)
}

fn lined(fx: &Fx, file: &str, n: usize) -> String {
    on_main(fx, file, &format!("{file}\n\nStw-Id: {}", id(n)))
}

fn put_meta(fx: &Fx, meta_ref: &str, meta: &str) {
    let file = fx.path.join(".git/record.json");
    fs::write(&file, meta).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", meta_ref, &blob]);
}

/// The record of a closed change as an older `stw` left it: no list of its commits.
fn old(fx: &Fx, n: usize, status: &str, bases: &[&str], head: &str, target: Option<&str>) {
    let cid = id(n);
    let mut facts = vec![json!({"k": "status", "v": status})];
    facts.extend(bases.iter().map(|base| json!({"k": "base", "v": base})));
    // what `save` notes of the work: the commits that a landing would name are those below it
    facts.push(json!({"k": "edge", "old": bases[0], "new": head, "origin": "work"}));
    let mut closed = json!({"k": "closed", "status": status});
    if let Some(target) = target {
        closed["proof"] = json!({"kind": "ancestor", "target_ref": target});
    }
    facts.push(closed);
    let meta = json!({"schema": 1, "id": cid, "facts": facts}).to_string();
    let prefix = format!("refs/stw/recovery/{cid}");
    git(&fx.path, &["update-ref", &format!("{prefix}/head"), head]);
    put_meta(fx, &format!("{prefix}/meta"), &meta);
}

fn plan(fx: &Fx, args: &[&str]) -> Value {
    let mut all = vec!["backfill-records"];
    all.extend(args);
    let doc = change(&fx.path, &all, 0);
    assert_eq!(doc["writes"], json!([]), "{doc}");
    doc
}

fn row<'a>(doc: &'a Value, cid: &str) -> &'a Value {
    doc["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == cid)
        .unwrap_or_else(|| panic!("no row of {cid}: {doc}"))
}

fn set(value: &Value) -> BTreeSet<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn of<const N: usize>(ids: [&String; N]) -> BTreeSet<String> {
    ids.into_iter().cloned().collect()
}

/// Take the list out of a closed record, as an older `stw` would have left it.
fn without_list(fx: &Fx, cid: &str) -> Vec<String> {
    let meta_ref = format!("refs/stw/recovery/{cid}/meta");
    let mut meta: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta_ref])).unwrap();
    let facts = meta["facts"].as_array_mut().unwrap();
    let listed = facts
        .iter()
        .find(|f| f["k"] == "commits")
        .map(|f| set(&f["v"]))
        .unwrap();
    facts.retain(|f| f["k"] != "commits");
    put_meta(fx, &meta_ref, &meta.to_string());
    listed.into_iter().collect()
}

#[test]
fn the_plan_lists_what_a_landing_listed_and_writes_nothing() {
    let fx = fixture();
    // a fast-forward landing and a rebase merge that `reconcile` closes
    let (first, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    commit(&ws, "two", "2\n", "two");
    change(&fx.path, &["land", &first], 0);
    let (second, ws) = start(&fx.path);
    let three = commit(&ws, "three", "3\n", "three");
    change(&fx.path, &["save", &second], 0);
    on_main(&fx, "other", "main moves");
    git(&fx.path, &["cherry-pick", &three]);
    let into = ["reconcile", &second, "--into", "refs/heads/main"];
    change(&fx.path, &into, 0);
    let landed = [without_list(&fx, &first), without_list(&fx, &second)];
    let refs = git(&fx.path, &["for-each-ref"]);
    let before = crate::common::tree_snapshot(&fx.path);
    let doc = plan(&fx, &[]);
    assert_eq!(crate::common::tree_snapshot(&fx.path), before);
    assert_eq!(git(&fx.path, &["for-each-ref"]), refs);
    for (cid, listed) in [&first, &second].into_iter().zip(&landed) {
        let row = row(&doc, cid);
        assert_eq!(row["action"], "fill", "{doc}");
        assert_eq!(row["target_ref"], "refs/heads/main", "{doc}");
        assert_eq!(set(&row["commits"]), listed.iter().cloned().collect());
    }
    assert_eq!(doc["fill"], 2, "{doc}");
    assert_eq!(plan(&fx, &[])["plan_sum"], doc["plan_sum"]);
}

#[test]
fn the_plan_takes_only_commits_of_the_target_that_name_the_change_alone() {
    let fx = fixture();
    let under = lined(&fx, "under", 1);
    let base = on_main(&fx, "base", "base without a line");
    let own = lined(&fx, "own", 1);
    let plain = on_main(&fx, "plain", "no line");
    on_main(
        &fx,
        "both",
        &format!("b\n\nStw-Id: {}\nStw-Id: {}", id(1), id(2)),
    );
    on_main(&fx, "foreign", &format!("f\n\nStw-Id: {}", id(3)));
    let tip = head(&fx);
    old(&fx, 1, "landed", &[&base], &tip, Some("refs/heads/main"));
    let doc = plan(&fx, &[]);
    let row = row(&doc, &id(1));
    assert_eq!(set(&row["commits"]), of([&own]), "{under} {doc}");
    assert_eq!(set(&row["unlisted"]), of([&plain]), "{doc}");
}

#[test]
fn a_squash_without_a_line_leaves_nothing_to_list() {
    let fx = fixture();
    let base = head(&fx);
    let work = side(&fx, "work", &[("one", "one"), ("two", "two")]);
    git(&fx.path, &["merge", "-q", "--squash", "work"]);
    git(&fx.path, &["commit", "-q", "-m", "squash of the work"]);
    old(
        &fx,
        1,
        "landed",
        &[&base],
        &work[1],
        Some("refs/heads/main"),
    );
    let doc = plan(&fx, &[]);
    assert_eq!(row(&doc, &id(1))["reason"], "content-missing", "{doc}");
}

#[test]
fn a_base_that_was_moved_onto_the_work_gives_way_to_an_earlier_one() {
    let fx = fixture();
    let base = head(&fx);
    let own = lined(&fx, "own", 1);
    let tip = lined(&fx, "other", 2);
    old(
        &fx,
        1,
        "landed",
        &[&base, &tip],
        &tip,
        Some("refs/heads/main"),
    );
    let doc = plan(&fx, &[]);
    let row = row(&doc, &id(1));
    assert_eq!(set(&row["commits"]), of([&own]), "{doc}");
    assert_eq!(row["base"], base.as_str(), "{doc}");
    assert_eq!(row["earlier_base"], true, "{doc}");
}

#[test]
fn every_record_that_is_left_out_has_a_reason() {
    let fx = fixture();
    let base = head(&fx);
    let own = lined(&fx, "own", 1);
    let tip = head(&fx);
    let main = Some("refs/heads/main");
    old(&fx, 1, "landed", &[&base], &tip, None);
    old(&fx, 2, "abandoned", &[&base], &tip, main);
    old(&fx, 3, "landed", &[&base], &tip, Some("refs/heads/gone"));
    old(&fx, 4, "landed", &[&base], &tip, main);
    put_meta(&fx, &format!("refs/stw/recovery/{}/meta", id(4)), "{}");
    let (open, _) = start(&fx.path);
    let (listed, ws) = start(&fx.path);
    commit(&ws, "listed", "l\n", "listed");
    change(&fx.path, &["land", &listed], 0);
    let doc = plan(&fx, &[]);
    for (cid, why) in [
        (id(1), "no-target"),
        (id(2), "not-landed"),
        (id(3), "target-gone"),
        (id(4), "unreadable-record"),
        (open, "not-landed"),
        (listed, "has-list"),
    ] {
        assert_eq!(row(&doc, &cid)["action"], "skip", "{doc}");
        assert_eq!(row(&doc, &cid)["reason"], why, "{cid} {doc}");
    }
    assert_eq!(doc["skipped"]["not-landed"], 2, "{doc}");
    let with = plan(&fx, &["--into", "main"]);
    assert_eq!(set(&row(&with, &id(1))["commits"]), of([&own]), "{with}");
    assert_eq!(row(&with, &id(3))["reason"], "target-gone", "{with}");
    assert_ne!(with["plan_sum"], doc["plan_sum"]);
}

/// NOTE: the lineless commits that a landing names go through the same selection.
#[test]
fn a_named_commit_has_no_line_is_on_the_target_and_is_no_merge() {
    let fx = fixture();
    let base = head(&fx);
    let own = lined(&fx, "own", 1);
    git(&fx.path, &["checkout", "-q", "-b", "side"]);
    let side = on_main(&fx, "side", "side without a line");
    git(&fx.path, &["checkout", "-q", "main"]);
    on_main(&fx, "other", &format!("o\n\nStw-Id: {}", id(2)));
    git(
        &fx.path,
        &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
    );
    let target = head(&fx);
    let beyond = on_main(&fx, "beyond", "not on the target");
    git(&fx.path, &["update-ref", "refs/heads/release", &target]);
    old(
        &fx,
        1,
        "landed",
        &[&base],
        &beyond,
        Some("refs/heads/release"),
    );
    let doc = plan(&fx, &[]);
    let row = row(&doc, &id(1));
    assert_eq!(set(&row["commits"]), of([&own]), "{doc}");
    assert_eq!(set(&row["unlisted"]), of([&side]), "{doc}");
}

#[test]
fn the_text_names_five_commits_and_counts_the_rest() {
    let fx = fixture();
    let base = head(&fx);
    lined(&fx, "own", 1);
    for n in 0..7 {
        on_main(&fx, &format!("plain{n}"), "no line");
    }
    let tip = head(&fx);
    old(&fx, 1, "landed", &[&base], &tip, Some("refs/heads/main"));
    let out = super::change::stw(&fx.path, &["backfill-records"]);
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text
        .lines()
        .find(|l| l.contains("possibly work of this change"))
        .unwrap();
    assert!(line.ends_with(" and 2 more"), "{text}");
    assert!(text.contains("nothing was written"), "{text}");
}

/// Commits of `(file, content)` on a new branch at HEAD; the work tree is back on main afterwards.
fn side(fx: &Fx, branch: &str, files: &[(&str, &str)]) -> Vec<String> {
    git(&fx.path, &["checkout", "-q", "-b", branch]);
    let out = files
        .iter()
        .map(|(file, content)| gcommit(&fx.path, file, content, &format!("{branch} {file}")))
        .collect();
    git(&fx.path, &["checkout", "-q", "main"]);
    out
}

fn picked(fx: &Fx, commit: &str) -> String {
    git(&fx.path, &["cherry-pick", commit]);
    head(fx)
}

const MAIN: Option<&str> = Some("refs/heads/main");

#[test]
fn work_that_the_target_has_with_the_same_content_is_listed_by_content() {
    let fx = fixture();
    let base = head(&fx);
    let files = [
        ("one", "1\n"),
        ("two", "2\n"),
        ("three", "3\n"),
        ("four", "4\n"),
    ];
    let work = side(&fx, "work", &files);
    on_main(&fx, "moves", "main moves");
    let twins: Vec<String> = work.iter().map(|commit| picked(&fx, commit)).collect();
    old(&fx, 1, "landed", &[&base], &work[3], MAIN);
    let doc = plan(&fx, &[]);
    let row = row(&doc, &id(1));
    assert_eq!(row["source"], "content", "{doc}");
    // in the order of the target, newest first
    let newest_first: Vec<&String> = twins.iter().rev().collect();
    assert_eq!(row["commits"], json!(newest_first), "{doc}");
    assert_eq!(row["lineless_from_target"], 0, "{doc}");
    assert_eq!(doc["by_content"], 1, "{doc}");
    let out = super::change::stw(&fx.path, &["backfill-records"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("4 commits  by content"), "{text}");
    assert!(text.contains("(0 by trailer, 1 by content)"), "{text}");
}

#[test]
fn work_on_the_target_without_a_line_is_listed_by_content() {
    let fx = fixture();
    let base = head(&fx);
    let own = on_main(&fx, "own", "no line");
    old(&fx, 1, "landed", &[&base], &own, MAIN);
    // the commit itself counts, however often the target has its patch again
    git(&fx.path, &["revert", "--no-edit", "HEAD"]);
    picked(&fx, &own);
    let doc = plan(&fx, &[]);
    assert_eq!(row(&doc, &id(1))["source"], "content", "{doc}");
    assert_eq!(set(&row(&doc, &id(1))["commits"]), of([&own]), "{doc}");
    assert_eq!(row(&doc, &id(1))["lineless_from_target"], 1, "{doc}");
    // a record that changed gives another sum, though its row reads the same
    let meta_ref = format!("refs/stw/recovery/{}/meta", id(1));
    let meta = git(&fx.path, &["cat-file", "blob", &meta_ref]);
    put_meta(
        &fx,
        &meta_ref,
        &meta.replace("\"schema\":1", "\"schema\": 1"),
    );
    let again = plan(&fx, &[]);
    assert_eq!(row(&again, &id(1))["commits"], row(&doc, &id(1))["commits"]);
    assert_ne!(again["plan_sum"], doc["plan_sum"]);
}

#[test]
fn two_own_commits_with_one_counterpart_leave_the_record_as_it_is() {
    let fx = fixture();
    let base = head(&fx);
    let work = side(&fx, "work", &[("one", "1\n")]);
    git(&fx.path, &["checkout", "-q", "work"]);
    git(&fx.path, &["revert", "--no-edit", "HEAD"]);
    let revert = head(&fx);
    let again = picked(&fx, &work[0]);
    git(&fx.path, &["checkout", "-q", "main"]);
    on_main(&fx, "moves", "main moves");
    picked(&fx, &work[0]);
    picked(&fx, &revert);
    old(&fx, 1, "landed", &[&base], &again, MAIN);
    let doc = plan(&fx, &[]);
    assert_eq!(row(&doc, &id(1))["reason"], "ambiguous-content", "{doc}");
}

#[test]
fn one_commit_with_the_patch_needs_the_same_author_and_time() {
    let fx = fixture();
    let base = head(&fx);
    let work = side(&fx, "work", &[("one", "1\n")]);
    on_main(&fx, "moves", "main moves");
    picked(&fx, &work[0]);
    old(&fx, 1, "landed", &[&base], &work[0], MAIN);
    for other in [
        "--date=2001-01-01T00:00:00Z",
        "--author=Other <o@example.invalid>",
    ] {
        let twin = head(&fx);
        git(&fx.path, &["commit", "-q", "--amend", "--no-edit", other]);
        let doc = plan(&fx, &[]);
        assert_eq!(
            row(&doc, &id(1))["reason"],
            "content-missing",
            "{other} {doc}"
        );
        git(&fx.path, &["reset", "-q", "--hard", &twin]);
        assert_eq!(row(&plan(&fx, &[]), &id(1))["action"], "fill");
    }
}

#[test]
fn what_head_only_moved_to_is_not_work_of_the_record() {
    let fx = fixture();
    // the fast-forward is saved by itself, so the record says that HEAD only moved
    let (first, ws) = start(&fx.path);
    on_main(&fx, "theirs", "theirs without a line");
    git(&ws, &["merge", "-q", "--ff-only", "main"]);
    change(&fx.path, &["save", &first], 0);
    let own = gcommit(&ws, "mine", "m\n", "mine without a line");
    git(&fx.path, &["merge", "-q", "--ff-only", &own]);
    change(&fx.path, &["land", &first], 0);
    let doc = plan(&fx, &[]);
    assert_eq!(set(&row(&doc, &first)["commits"]), of([&own]), "{doc}");
    assert_eq!(row(&doc, &first)["lineless_from_target"], 1, "{doc}");

    // no save in between: it cannot be told, and the row counts both
    let (second, ws) = start(&fx.path);
    let theirs = on_main(&fx, "theirs2", "theirs without a line");
    git(&ws, &["merge", "-q", "--ff-only", "main"]);
    let own = gcommit(&ws, "mine2", "m\n", "mine without a line");
    git(&fx.path, &["merge", "-q", "--ff-only", &own]);
    change(&fx.path, &["land", &second], 0);
    let doc = plan(&fx, &[]);
    assert_eq!(
        set(&row(&doc, &second)["commits"]),
        of([&theirs, &own]),
        "{doc}"
    );
    assert_eq!(row(&doc, &second)["lineless_from_target"], 2, "{doc}");
    let out = super::change::stw(&fx.path, &["backfill-records"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("2 of them have no Stw-Id line"), "{text}");
}

#[test]
fn a_move_of_head_takes_no_commit_that_work_made_and_names_none_that_it_brought() {
    let fx = fixture();
    let base = head(&fx);
    let theirs = on_main(&fx, "theirs", "theirs without a line");
    let mine = side(&fx, "work", &[("mine", "m\n")]);
    old(&fx, 1, "landed", &[&base], &mine[0], MAIN);
    let meta_ref = format!("refs/stw/recovery/{}/meta", id(1));
    let mut meta: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta_ref])).unwrap();
    for new in [&theirs, &mine[0]] {
        let edge = json!({"k": "edge", "old": base, "new": new, "origin": "foreign"});
        meta["facts"].as_array_mut().unwrap().push(edge);
    }
    put_meta(&fx, &meta_ref, &meta.to_string());
    let doc = plan(&fx, &[]);
    assert_eq!(row(&doc, &id(1))["reason"], "content-missing", "{doc}");
    assert_eq!(row(&doc, &id(1))["unlisted"], Value::Null, "{doc}");
}

#[test]
fn a_move_away_and_back_does_not_leave_just_the_top_commit_in_the_plan() {
    returning_to_recorded_work(false);
}

#[test]
fn a_return_below_the_known_tip_never_produces_a_partial_list() {
    returning_to_recorded_work(true);
}

fn returning_to_recorded_work(below: bool) {
    let fx = fixture();
    let base = head(&fx);
    let first = on_main(&fx, "one", "first");
    let second = on_main(&fx, "two", "second");
    old(&fx, 1, "landed", &[&base], &second, Some("refs/heads/main"));
    let name = format!("refs/stw/recovery/{}/meta", id(1));
    let mut meta: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &name])).unwrap();
    let facts = meta["facts"].as_array_mut().unwrap();
    let mut moves = vec![(&second, &base)];
    if below {
        moves.push((&base, &first));
        moves.push((&first, &second));
    } else {
        moves.push((&base, &second));
    }
    for (old, new) in moves {
        facts.push(json!({"k": "edge", "old": old, "new": new, "origin": "foreign"}));
    }
    put_meta(&fx, &name, &meta.to_string());
    let doc = plan(&fx, &[]);
    let found = row(&doc, &id(1));
    assert_eq!(found["action"], "skip", "{doc}: missing {first}");
    assert_eq!(found["commits"], json!([]), "{doc}");
}

#[test]
fn nothing_is_found_by_content_while_a_record_cannot_be_read() {
    let fx = fixture();
    let base = head(&fx);
    let by_line = lined(&fx, "lined", 3);
    let own = on_main(&fx, "own", "no line");
    old(&fx, 1, "landed", &[&by_line], &own, MAIN);
    old(&fx, 2, "landed", &[&base], &own, MAIN);
    old(&fx, 3, "landed", &[&base], &by_line, MAIN);
    put_meta(&fx, &format!("refs/stw/recovery/{}/meta", id(2)), "{}");
    let doc = plan(&fx, &[]);
    assert_eq!(
        row(&doc, &id(1))["reason"],
        "other-record-unreadable",
        "{doc}"
    );
    assert_eq!(row(&doc, &id(1))["unreadable"], json!([id(2)]), "{doc}");
    assert_eq!(row(&doc, &id(3))["source"], "trailer", "{doc}");
}

#[test]
fn one_commit_that_is_missing_leaves_the_record_as_it_is() {
    let fx = fixture();
    let base = head(&fx);
    let work = side(&fx, "work", &[("one", "1\n"), ("two", "2\n")]);
    on_main(&fx, "moves", "main moves");
    picked(&fx, &work[0]);
    old(&fx, 1, "landed", &[&base], &work[1], MAIN);
    let doc = plan(&fx, &[]);
    assert_eq!(row(&doc, &id(1))["reason"], "content-missing", "{doc}");
    assert_eq!(row(&doc, &id(1))["commits"], json!([]), "{doc}");
}

#[test]
fn of_two_commits_with_the_patch_the_author_time_decides_or_none() {
    let fx = fixture();
    let base = head(&fx);
    let work = side(&fx, "work", &[("one", "1\n")]);
    on_main(&fx, "moves", "main moves");
    let first = picked(&fx, &work[0]);
    git(&fx.path, &["revert", "--no-edit", "HEAD"]);
    picked(&fx, &work[0]);
    old(&fx, 1, "landed", &[&base], &work[0], MAIN);
    let doc = plan(&fx, &[]);
    assert_eq!(row(&doc, &id(1))["reason"], "ambiguous-content", "{doc}");
    let date = "--date=2001-01-01T00:00:00Z";
    git(&fx.path, &["commit", "-q", "--amend", "--no-edit", date]);
    let doc = plan(&fx, &[]);
    assert_eq!(set(&row(&doc, &id(1))["commits"]), of([&first]), "{doc}");
}

#[test]
fn content_that_another_change_has_is_not_listed() {
    // a line of another change on the commit of the target itself, or on the counterpart
    let fx = fixture();
    let base = head(&fx);
    let foreign = lined(&fx, "foreign", 9);
    old(&fx, 1, "landed", &[&base], &foreign, MAIN);
    let above = head(&fx);
    let work = side(&fx, "work", &[("one", "1\n")]);
    on_main(&fx, "moves", "main moves");
    picked(&fx, &work[0]);
    let message = format!("twin\n\nStw-Id: {}", id(9));
    git(&fx.path, &["commit", "-q", "--amend", "-m", &message]);
    old(&fx, 2, "landed", &[&above], &work[0], MAIN);
    let doc = plan(&fx, &[]);
    for n in [1, 2] {
        assert_eq!(row(&doc, &id(n))["reason"], "claimed-by-other", "{n} {doc}");
    }

    // another record holds the same commit, and the plan says that the commit is shared
    let fx = fixture();
    let base = head(&fx);
    let own = on_main(&fx, "own", "no line");
    old(&fx, 1, "landed", &[&base], &own, MAIN);
    old(&fx, 2, "landed", &[&base], &own, MAIN);
    let doc = plan(&fx, &[]);
    for n in [1, 2] {
        assert_eq!(row(&doc, &id(n))["reason"], "claimed-by-other", "{doc}");
        assert_eq!(set(&row(&doc, &id(n))["shared"]), of([&own]), "{doc}");
    }
    let out = super::change::stw(&fx.path, &["backfill-records"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("other records have them too"), "{text}");

    // two records with the same work, whose one counterpart neither of them holds
    let fx = fixture();
    let base = head(&fx);
    let one = side(&fx, "one", &[("same", "s\n")]);
    // Backfill matches author and author time too. Copy both even across a second boundary,
    // with -x so the second commit has a different id even in the same second.
    git(&fx.path, &["checkout", "-q", "-b", "two"]);
    git(&fx.path, &["cherry-pick", "-x", &one[0]]);
    let two = head(&fx);
    assert_ne!(one[0], two);
    git(&fx.path, &["checkout", "-q", "main"]);
    on_main(&fx, "moves", "main moves");
    picked(&fx, &one[0]);
    old(&fx, 1, "landed", &[&base], &one[0], MAIN);
    old(&fx, 2, "landed", &[&base], &two, MAIN);
    let doc = plan(&fx, &[]);
    for n in [1, 2] {
        assert_eq!(row(&doc, &id(n))["reason"], "claimed-by-other", "{doc}");
    }
}

#[test]
fn merges_and_empty_commits_are_not_taken() {
    let fx = fixture();
    let base = head(&fx);
    git(&fx.path, &["commit", "-q", "--allow-empty", "-m", "empty"]);
    let empty = head(&fx);
    old(&fx, 1, "landed", &[&base], &empty, MAIN);
    side(&fx, "branch", &[("branch", "b\n")]);
    on_main(&fx, "moves", "main moves");
    git(
        &fx.path,
        &["merge", "-q", "--no-ff", "-m", "merge", "branch"],
    );
    let merge = head(&fx);
    old(&fx, 2, "landed", &[&empty], &merge, MAIN);
    let doc = plan(&fx, &[]);
    for n in [1, 2] {
        assert_eq!(row(&doc, &id(n))["reason"], "merge-or-empty", "{doc}");
    }
}

#[test]
fn three_hundred_records_get_their_rows() {
    let fx = fixture();
    let base = head(&fx);
    let mut stream = String::new();
    for n in 0..300 {
        let message = format!("work {n}\n\nStw-Id: {}\n", id(n));
        stream.push_str(&format!(
            "commit refs/heads/main\ncommitter F <f@example.invalid> {} +0000\ndata {}\n{message}",
            1_800_000_000 + n,
            message.len()
        ));
        if n == 0 {
            stream.push_str(&format!("from {base}\n"));
        }
        stream.push('\n');
    }
    let file = fx.path.join(".git/stream");
    fs::write(&file, stream).unwrap();
    let out = std::process::Command::new("git")
        .current_dir(&fx.path)
        .args(["fast-import", "--quiet"])
        .stdin(fs::File::open(&file).unwrap())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let tip = git(&fx.path, &["rev-parse", "main"]);
    for n in 0..300 {
        old(&fx, n, "landed", &[&base], &tip, Some("refs/heads/main"));
    }
    let doc = plan(&fx, &[]);
    assert_eq!(doc["fill"], 300, "{}", doc["skipped"]);
}
