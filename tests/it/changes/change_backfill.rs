//! `stw change backfill-records`: the plan for the landed lists that old records lack, and `--apply`, which writes
//! them.
use std::collections::BTreeSet;
use std::fs;
use std::process::{Command, Stdio};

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

/// A numbered closed Change record without a recorded commit list.
fn old(fx: &Fx, n: usize, status: &str, bases: &[&str], head: &str, target: Option<&str>) {
    let cid = id(n);
    let mut facts = vec![json!({"k": "status", "v": status})];
    facts.extend(bases.iter().map(|base| json!({"k": "base", "v": base})));
    // what `save` notes of the work: the commits that a landing would name are those below it
    facts.push(json!({"k": "edge", "old": bases[0], "new": head, "origin": "work", "number": 1}));
    let mut closed = json!({"k": "closed", "status": status});
    if let Some(target) = target {
        closed["proof"] = json!({"kind": "ancestor", "target_ref": target});
    }
    facts.push(closed);
    let current = if bases.last().copied() == Some(head) {
        Value::Null
    } else {
        json!(1)
    };
    let meta = json!({"schema": 1, "id": cid, "current": current, "facts": facts}).to_string();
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
    for (new, number) in [(&theirs, 2), (&mine[0], 3)] {
        let edge =
            json!({"k": "edge", "old": base, "new": new, "origin": "foreign", "number": number});
        meta["facts"].as_array_mut().unwrap().push(edge);
    }
    meta["facts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"k": "kept", "v": mine[0]}));
    meta["current"] = json!(3);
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
    let mut number = 1;
    for (old, new) in moves {
        number += 1;
        facts.push(
            json!({"k": "edge", "old": old, "new": new, "origin": "foreign", "number": number}),
        );
    }
    meta["current"] = json!(number);
    put_meta(&fx, &name, &meta.to_string());
    let doc = plan(&fx, &[]);
    let found = row(&doc, &id(1));
    assert_eq!(found["action"], "skip", "{doc}: missing {first}");
    assert_ne!(found["reason"], "unreadable-record", "{doc}");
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

fn refs(fx: &Fx) -> String {
    git(
        &fx.path,
        &["for-each-ref", "refs/stw/recovery", "refs/heads"],
    )
}

fn record(fx: &Fx, cid: &str) -> Value {
    let meta_ref = format!("refs/stw/recovery/{cid}/meta");
    serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta_ref])).unwrap()
}

/// The `commits` facts of a closed record.
fn lists(fx: &Fx, cid: &str) -> Vec<Value> {
    let meta = record(fx, cid);
    let facts = meta["facts"].as_array().unwrap().iter();
    facts.filter(|f| f["k"] == "commits").cloned().collect()
}

fn apply(fx: &Fx, args: &[&str], exit: i32) -> Value {
    let mut all = vec!["backfill-records", "--apply"];
    all.extend(args);
    change(&fx.path, &all, exit)
}

/// `stw <command>` in the main work tree.
fn top(fx: &Fx, command: &str) {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .stdin(Stdio::null())
        .arg(command)
        .output()
        .unwrap();
    assert!(out.status.success(), "{command}: {out:?}");
}

fn journal_files(fx: &Fx) -> usize {
    fs::read_dir(fx.path.join(".git/stw/journal")).map_or(0, |dir| {
        dir.filter(|e| {
            let name = e.as_ref().unwrap().file_name();
            name.to_string_lossy().ends_with(".refs.json")
        })
        .count()
    })
}

/// Two records to fill, by line and by content, and one without a target.
fn two_to_fill() -> (Fx, String, String) {
    let fx = fixture();
    let base = head(&fx);
    let by_line = lined(&fx, "lined", 1);
    let plain = on_main(&fx, "plain", "no line");
    old(&fx, 1, "landed", &[&base], &plain, MAIN);
    let by_content = on_main(&fx, "own", "own without a line");
    old(&fx, 2, "landed", &[&plain], &by_content, MAIN);
    let untargeted = on_main(&fx, "third", "third without a line");
    old(&fx, 3, "landed", &[&by_content], &untargeted, None);
    (fx, by_line, by_content)
}

#[test]
fn apply_writes_derived_lists_in_one_operation_that_undo_takes_back() {
    let (fx, by_line, by_content) = two_to_fill();
    let before = refs(&fx);
    let plain = record(&fx, &id(3));
    let doc = apply(&fx, &[], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(doc["writes"], json!(["local-ref"]), "{doc}");
    assert_eq!(doc["filled"], 2, "{doc}");
    assert_eq!(doc["skipped"]["no-target"], 1, "{doc}");
    assert_eq!(row(&doc, &id(3))["reason"], "no-target", "{doc}");
    for (n, commit, source) in [(1, &by_line, "trailer"), (2, &by_content, "content")] {
        let found = lists(&fx, &id(n));
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0]["v"], json!([commit]), "{found:?}");
        assert_eq!(found[0]["why"], "derived", "{found:?}");
        assert_eq!(found[0]["source"], source, "{found:?}");
        assert_eq!(found[0]["target"], "refs/heads/main", "{found:?}");
        assert!(found[0]["at"].is_u64(), "{found:?}");
    }
    assert_eq!(record(&fx, &id(3)), plain);
    assert_eq!(journal_files(&fx), 1);
    assert!(doc["operation"]
        .as_str()
        .unwrap()
        .starts_with("backfill-records-"));
    let after = refs(&fx);
    assert_eq!(row(&plan(&fx, &[]), &id(1))["reason"], "has-list");

    top(&fx, "undo");
    assert_eq!(refs(&fx), before);
    top(&fx, "redo");
    assert_eq!(refs(&fx), after);

    // a second run has nothing left
    let journal = journal_files(&fx);
    let again = apply(&fx, &[], 0);
    assert_eq!(again["filled"], 0, "{again}");
    assert_eq!(again["writes"], json!([]), "{again}");
    assert_eq!(again["operation"], Value::Null, "{again}");
    assert_eq!(refs(&fx), after);
    assert_eq!(journal_files(&fx), journal);
}

#[test]
fn apply_names_what_it_leaves_out_of_a_list_and_every_record_it_skips() {
    let (fx, _, _) = two_to_fill();
    let out = super::change::stw(&fx.path, &["backfill-records", "--apply"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("possibly work of this change"), "{text}");
    assert!(
        text.contains(&format!("{}  skip  no-target", id(3))),
        "{text}"
    );
    assert!(text.contains("filled 2 records"), "{text}");
    assert!(text.contains("stw undo"), "{text}");
    assert!(!text.contains("nothing was written"), "{text}");
}

#[test]
fn apply_of_another_plan_than_the_one_named_writes_nothing() {
    let (fx, _, _) = two_to_fill();
    let sum = plan(&fx, &[])["plan_sum"].as_str().unwrap().to_string();
    let before = refs(&fx);
    // --into gives the third record a target, so the lists differ
    let doc = apply(&fx, &["--into", "main", "--plan-sum", &sum], 1);
    assert_eq!(doc["error"]["code"], "plan-changed", "{doc}");
    assert_eq!(refs(&fx), before);
    assert_eq!(journal_files(&fx), 0);
    assert_eq!(apply(&fx, &["--plan-sum", &sum], 0)["filled"], 2);
    let out = super::change::stw(&fx.path, &["backfill-records", "--plan-sum", &sum]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}

#[test]
fn apply_writes_nothing_while_one_record_is_being_changed() {
    let (fx, _, _) = two_to_fill();
    let locks = fx.path.join(".git/stw/changes");
    fs::create_dir_all(&locks).unwrap();
    let file = fs::File::create(locks.join(format!("{}.flock", id(2)))).unwrap();
    file.try_lock().unwrap();
    let before = refs(&fx);
    let doc = apply(&fx, &[], 1);
    assert_eq!(doc["error"]["code"], "change-busy", "{doc}");
    assert_eq!(refs(&fx), before);
    assert_eq!(journal_files(&fx), 0);
}

#[test]
fn apply_writes_nothing_when_a_record_moves_after_the_plan() {
    let (fx, _, _) = two_to_fill();
    let (child, release) = paused_apply(&fx);
    let meta_ref = format!("refs/stw/recovery/{}/meta", id(2));
    let mut meta = record(&fx, &id(2));
    meta["facts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"k": "name", "v": "moved"}));
    put_meta(&fx, &meta_ref, &meta.to_string());
    let before = refs(&fx);
    fs::write(&release, "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "moved-since", "{doc}");
    assert_eq!(
        doc["next"][0]["command"], "stw change backfill-records",
        "{doc}"
    );
    assert_eq!(refs(&fx), before);
    assert_eq!(journal_files(&fx), 0);
}

/// A run holds one lock file per record, and the system gives a process only so many open files (256 on macOS).
#[test]
fn apply_and_undo_take_more_records_than_the_soft_limit_of_open_files() {
    let fx = fixture();
    let base = head(&fx);
    for n in 0..90 {
        lined(&fx, &format!("f{n}"), n);
    }
    let tip = head(&fx);
    for n in 0..90 {
        old(&fx, n, "landed", &[&base], &tip, MAIN);
    }
    let before = refs(&fx);
    let limited = |command: &str| {
        let out = Command::new("sh")
            .current_dir(&fx.path)
            .stdin(Stdio::null())
            .args(["-c", &format!("ulimit -S -n 64 && exec \"$0\" {command}")])
            .arg(env!("CARGO_BIN_EXE_stw"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{command}: {out:?}");
    };
    limited("change backfill-records --apply");
    assert_eq!(plan(&fx, &[])["skipped"]["has-list"], 90);
    limited("undo");
    assert_eq!(refs(&fx), before);
}

/// `stw <args>` in the main work tree, with all three signals sent to the process itself at the step `at`.
fn interrupted_at(fx: &Fx, args: &[&str], at: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .stdin(Stdio::null())
        .args(args)
        .env("STW_UNDO_INT_AT", at)
        .output()
        .unwrap()
}

/// The lock files that a ref transaction left behind.
fn ref_locks(fx: &Fx) -> Vec<String> {
    let mut found = Vec::new();
    for n in 1..=3 {
        let dir = fx.path.join(format!(".git/refs/stw/recovery/{}", id(n)));
        for entry in fs::read_dir(dir).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            if name.ends_with(".lock") {
                found.push(name);
            }
        }
    }
    found
}

#[test]
fn a_signal_while_apply_writes_does_not_stop_it_half_way() {
    for step in ["run-after-journal", "run-after-refs"] {
        let (fx, _, _) = two_to_fill();
        let before = refs(&fx);
        let out = interrupted_at(&fx, &["change", "backfill-records", "--apply"], step);
        assert_eq!(out.status.code(), Some(0), "{step}: {out:?}");
        assert_eq!(row(&plan(&fx, &[]), &id(1))["reason"], "has-list", "{step}");
        assert!(ref_locks(&fx).is_empty(), "{step}");
        // the journal record is closed: undo takes the whole run back
        top(&fx, "undo");
        assert_eq!(refs(&fx), before, "{step}");
    }
}

#[test]
fn a_signal_while_undo_or_redo_moves_the_records_does_not_stop_it_half_way() {
    let (fx, _, _) = two_to_fill();
    let before = refs(&fx);
    apply(&fx, &[], 0);
    let after = refs(&fx);
    for (command, wanted) in [("undo", &before), ("redo", &after)] {
        for step in ["run-before-refs", "run-after-refs"] {
            let out = interrupted_at(&fx, &[command], step);
            assert_eq!(out.status.code(), Some(0), "{command} {step}: {out:?}");
            assert_eq!(&refs(&fx), wanted, "{command} {step}");
            assert!(ref_locks(&fx).is_empty(), "{command} {step}");
            // back to where this step started, for the next one
            let other = if command == "undo" { "redo" } else { "undo" };
            if step == "run-before-refs" {
                top(&fx, other);
            }
        }
    }
}

/// `--apply` paused between its plan and its write.
fn paused_apply(fx: &Fx) -> (std::process::Child, std::path::PathBuf) {
    let release = fx.path.join(".git/release");
    let child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["change", "backfill-records", "--apply", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .env("STW_UNDO_PAUSE_AT", "backfill-after-plan")
        .env("STW_UNDO_PAUSE_FILE", &release)
        .spawn()
        .unwrap();
    let reached = fx.path.join(".git/release.reached");
    let start = std::time::Instant::now();
    while !reached.exists() {
        assert!(start.elapsed().as_secs() < 60, "no pause");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    (child, release)
}

#[test]
fn an_interrupt_before_the_records_are_written_writes_nothing() {
    let (fx, _, _) = two_to_fill();
    let before = refs(&fx);
    let (child, release) = paused_apply(&fx);
    // SAFETY: kill(2) on the child that this test started and has not waited for
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    fs::write(&release, "").unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(130), "{out:?}");
    assert_eq!(refs(&fx), before);
    assert_eq!(journal_files(&fx), 0);
}

#[test]
fn a_ref_that_the_transaction_cannot_take_names_the_command_to_run_again() {
    let (fx, _, _) = two_to_fill();
    let before = refs(&fx);
    let lock = format!(".git/refs/stw/recovery/{}/meta.lock", id(2));
    fs::write(fx.path.join(lock), "").unwrap();
    let doc = apply(&fx, &[], 1);
    assert_eq!(doc["error"]["code"], "moved-since", "{doc}");
    assert_eq!(doc["error"]["next"], "stw change backfill-records", "{doc}");
    assert_eq!(refs(&fx), before);
}
