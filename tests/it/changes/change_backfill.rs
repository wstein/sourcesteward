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
    on_main(&fx, "squashed", "squash of the work");
    let tip = head(&fx);
    old(&fx, 1, "landed", &[&base], &tip, Some("refs/heads/main"));
    let doc = plan(&fx, &[]);
    assert_eq!(row(&doc, &id(1))["reason"], "no-commit-names-it", "{doc}");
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
