//! `follows`: what a Change sits on, recorded by `start` and `set`, and read from the base of older records.
use std::fs;

use serde_json::{json, Value};

use super::change::{commit, fixture, git, json as change, record, reference, state, stw};
use crate::common::Fx;

/// A saved Change above `base` with one commit that adds `file`; `base` `None` starts at HEAD.
fn saved(fx: &Fx, file: &str, base: Option<&str>) -> (String, String) {
    let mut args = vec!["start", "--name", file];
    args.extend(base.iter().flat_map(|base| ["--base", base]));
    let done = change(&fx.path, &args, 0);
    let id = done["change"]["id"].as_str().unwrap().to_string();
    let ws = std::path::PathBuf::from(done["change"]["worktree"].as_str().unwrap());
    let head = commit(&ws, file, &format!("{file}\n"), file);
    change(&ws, &["save", &id], 0);
    (id, head)
}

fn follows(fx: &Fx, id: &str) -> Value {
    change(&fx.path, &["show", id], 0)["change"]["follows"].clone()
}

fn branch(name: &str, source: &str) -> Value {
    json!({"kind": "branch", "value": name, "source": source})
}

fn on(id: &str, source: &str) -> Value {
    json!({"kind": "change", "value": id, "source": source})
}

/// Put `facts` as the record of `id`, as an older or newer stw would have written it.
fn rewrite(fx: &Fx, id: &str, edit: impl FnOnce(&mut Vec<Value>)) {
    let mut meta = record(fx, id);
    edit(meta["facts"].as_array_mut().unwrap());
    let file = fx.path.join(".git/rewritten-meta");
    fs::write(&file, meta.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
}

fn forget(fx: &Fx, id: &str) {
    rewrite(fx, id, |facts| facts.retain(|f| f["k"] != "follows"));
}

#[test]
fn start_records_the_default_branch_or_the_open_change_below() {
    let fx = fixture();
    let (low, head) = saved(&fx, "low", None);
    assert_eq!(follows(&fx, &low), branch("refs/heads/main", "recorded"));
    let (up, _) = saved(&fx, "up", Some(&head));
    assert_eq!(follows(&fx, &up), on(&low, "recorded"));
    let shown = change(&fx.path, &["show", &up], 0)["change"]["history"].to_string();
    assert!(shown.contains(&format!("change:{low}")), "{shown}");
    for args in [vec!["show", up.as_str()], vec!["list"]] {
        let out = stw(&fx.path, &args);
        let out = String::from_utf8(out.stdout).unwrap();
        assert!(out.contains("follows "), "{args:?}: {out}");
        assert!(!out.contains("(derived)"), "{args:?}: {out}");
    }
    // a commit that is neither on a default branch nor the head of a Change
    git(&fx.path, &["checkout", "-qb", "side"]);
    let tip = commit(&fx.path, "side", "side\n", "side");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (loose, _) = saved(&fx, "loose", Some(&tip));
    assert_eq!(follows(&fx, &loose), Value::Null);
}

#[test]
fn a_record_without_the_fact_is_read_from_its_base_and_nothing_is_written() {
    let fx = fixture();
    let (low, head) = saved(&fx, "low", None);
    let (up, _) = saved(&fx, "up", Some(&head));
    forget(&fx, &low);
    forget(&fx, &up);
    let before = (state(&fx), reference(&fx, &up, "meta"));
    assert_eq!(follows(&fx, &low), branch("refs/heads/main", "derived"));
    assert_eq!(follows(&fx, &up), on(&low, "derived"));
    let out = stw(&fx.path, &["show", &up]);
    assert!(String::from_utf8(out.stdout).unwrap().contains("(derived)"));
    let listed = change(&fx.path, &["list"], 0);
    let row = listed["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == up.as_str())
        .unwrap();
    assert_eq!(row["follows"], on(&low, "derived"));
    assert_eq!((state(&fx), reference(&fx, &up, "meta")), before);

    // the Change below was corrected: its earlier head still says what `up` sits on
    let ws = fx.path.join(".worktrees").join(&low);
    fs::write(ws.join("low"), "low, corrected\n").unwrap();
    git(&ws, &["commit", "-qa", "--amend", "--no-edit"]);
    change(&ws, &["save", &low], 0);
    assert_eq!(follows(&fx, &up), on(&low, "derived"));
}

#[test]
fn a_base_that_two_changes_had_names_neither() {
    let fx = fixture();
    let (_, head) = saved(&fx, "low", None);
    let (up, _) = saved(&fx, "up", Some(&head));
    let (other, _) = saved(&fx, "other", None);
    rewrite(&fx, &other, |facts| {
        facts.push(json!({"k": "edge", "kind": "amend", "old": head, "new": head, "at": 1}))
    });
    forget(&fx, &up);
    assert_eq!(follows(&fx, &up), Value::Null);
}

#[test]
fn set_records_replaces_and_removes_it() {
    let fx = fixture();
    let (low, head) = saved(&fx, "low", None);
    let (up, _) = saved(&fx, "up", Some(&head));
    git(&fx.path, &["branch", "release", "main"]);
    let meta = reference(&fx, &up, "meta");
    let plan = change(
        &fx.path,
        &["set", &up, "--follows", "release", "--dry-run"],
        0,
    );
    assert_eq!(plan["outcome"], "planned", "{plan}");
    assert_eq!(reference(&fx, &up, "meta"), meta);

    change(&fx.path, &["set", &up, "--follows", "release"], 0);
    assert_eq!(follows(&fx, &up), branch("refs/heads/release", "recorded"));
    change(&fx.path, &["set", &up, "--follows", &low], 0);
    assert_eq!(follows(&fx, &up), on(&low, "recorded"));
    let same = change(&fx.path, &["set", &up, "--follows", &low], 0);
    assert_eq!(same["outcome"], "unchanged", "{same}");
    change(&fx.path, &["set", &up, "--follows", "main"], 0);
    assert_eq!(follows(&fx, &up), branch("refs/heads/main", "recorded"));
    change(&fx.path, &["set", &up, "--follows", ""], 0);
    assert_eq!(follows(&fx, &up), on(&low, "derived"));
}

#[test]
fn set_refuses_itself_a_circle_and_a_name_of_nothing() {
    let fx = fixture();
    let (low, head) = saved(&fx, "low", None);
    let (up, top) = saved(&fx, "up", Some(&head));
    let (third, _) = saved(&fx, "third", Some(&top));
    let before = state(&fx);
    for (id, value, code) in [
        (&low, low.as_str(), "follows-cycle"),
        (&low, up.as_str(), "follows-cycle"),
        (&low, third.as_str(), "follows-cycle"),
        (&low, "no-such-thing", "unknown-follows"),
    ] {
        let no = change(&fx.path, &["set", id, "--follows", value], 1);
        assert_eq!(no["error"]["code"], code, "{value}: {no}");
        assert_eq!(state(&fx), before, "{value}");
    }
}

/// What an older stw does with `follows` is what this one does with a fact it does not know.
#[test]
fn a_fact_of_an_unknown_kind_changes_nothing_for_the_readers() {
    let fx = fixture();
    let (low, _) = saved(&fx, "low", None);
    rewrite(&fx, &low, |facts| {
        facts.push(json!({"k": "of-a-later-stw", "v": "x", "at": 1}))
    });
    change(&fx.path, &["show", &low], 0);
    change(&fx.path, &["list"], 0);
    let ws = fx.path.join(".worktrees").join(&low);
    commit(&ws, "more", "more\n", "more");
    change(&ws, &["save", &low], 0);
    change(&fx.path, &["land", &low, "--into", "main"], 0);
    let at = format!("refs/stw/recovery/{low}/meta");
    let kept = git(&fx.path, &["cat-file", "blob", &at]);
    assert!(kept.contains("of-a-later-stw"), "{kept}");
}

#[test]
fn a_change_without_commits_of_its_own_is_not_the_one_below() {
    let fx = fixture();
    git(&fx.path, &["checkout", "-qb", "side"]);
    let tip = commit(&fx.path, "side", "side\n", "side");
    git(&fx.path, &["checkout", "-q", "main"]);
    change(&fx.path, &["start", "--name", "empty", "--base", &tip], 0);
    let (next, _) = saved(&fx, "next", Some(&tip));
    assert_eq!(follows(&fx, &next), Value::Null);
}
