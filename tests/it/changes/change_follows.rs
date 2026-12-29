//! `follows`: what a Change sits on, recorded by `start`, `restack --onto` and `repair`, and read from the base of older records.
use std::fs;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::change::{commit, fixture, git, json as change, record, reference, state, stw, text};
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
    change(&fx.path, &["show", id], 0)["data"]["change"]["follows"].clone()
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
    replace_meta(fx, id, meta);
}

fn replace_meta(fx: &Fx, id: &str, meta: Value) {
    let file = fx.path.join(".git/rewritten-meta");
    fs::write(&file, meta.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
}

/// Simulate a pre-0.7 record edited separately from its commits.
pub(super) fn legacy_link(fx: &Fx, id: &str, value: &str) {
    rewrite(fx, id, |facts| facts.push(json!({"k":"follows","v":value})));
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
    let shown = change(&fx.path, &["show", &up], 0)["data"]["change"]["history"].to_string();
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
    let row = listed["data"]["items"]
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
        facts.push(
            json!({"k": "edge", "kind": "amend", "old": head, "new": head, "number": 2, "at": 1}),
        )
    });
    forget(&fx, &up);
    assert_eq!(follows(&fx, &up), Value::Null);
}

#[test]
fn restack_records_and_replaces_the_link() {
    let fx = fixture();
    let (low, head) = saved(&fx, "low", None);
    let (up, _) = saved(&fx, "up", Some(&head));
    git(&fx.path, &["branch", "release", "main"]);
    let meta = reference(&fx, &up, "meta");
    let plan = change(
        &fx.path,
        &["restack", &up, "--onto", "release", "--dry-run"],
        0,
    );
    assert_eq!(plan["outcome"], "planned", "{plan}");
    assert_eq!(reference(&fx, &up, "meta"), meta);

    change(&fx.path, &["restack", &up, "--onto", "release"], 0);
    assert_eq!(follows(&fx, &up), branch("refs/heads/release", "recorded"));
    change(&fx.path, &["restack", &up, "--onto", &low], 0);
    assert_eq!(follows(&fx, &up), on(&low, "recorded"));
    let same = change(&fx.path, &["restack", &up, "--onto", &low], 0);
    assert!(same["operation"].is_null(), "{same}");
    change(&fx.path, &["restack", &up, "--onto", "main"], 0);
    assert_eq!(follows(&fx, &up), branch("refs/heads/main", "recorded"));
}

#[test]
fn restack_refuses_itself_a_circle_and_a_name_of_nothing() {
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
        let no = change(&fx.path, &["restack", id, "--onto", value], 1);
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

#[test]
fn set_follows_refuses_with_the_replacement_and_no_write() {
    let fx = fixture();
    let (a, _) = saved(&fx, "lower", None);
    let before = state(&fx);
    let refused = change(&fx.path, &["set", &a, "--follows", "main"], 2);
    assert!(
        refused
            .to_string()
            .contains(&format!("stw change restack {a} --onto main")),
        "{refused}"
    );
    let empty = change(&fx.path, &["set", &a, "--follows", ""], 2);
    assert!(
        empty
            .to_string()
            .contains(&format!("stw change restack {a} --onto ID|BRANCH")),
        "{empty}"
    );
    assert_eq!(state(&fx), before);
}

#[test]
fn two_restack_at_once_cannot_close_a_circle() {
    let fx = fixture();
    let (one, _) = saved(&fx, "one", None);
    let (two, _) = saved(&fx, "two", None);
    let pause = fx.path.join(".git/pause");
    let reached = fx.path.join(".git/pause.reached");
    let first = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("STW_UNDO_PAUSE_AT", "before-meta-ref")
        .env("STW_UNDO_PAUSE_FILE", &pause)
        .env("STW_ACTOR", "script")
        .args(["change", "restack", &one, "--onto", &two, "--json"])
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !reached.exists() {
        assert!(start.elapsed().as_secs() < 60, "the pause was not reached");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let second = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .stdin(Stdio::null())
        .env("STW_CHANGE_MOVE_WAIT", "1")
        .env("STW_ACTOR", "script")
        .args(["change", "restack", &two, "--onto", &one, "--json"])
        .output()
        .unwrap();
    fs::write(&pause, "").unwrap();
    let out = first.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let no: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert!(
        matches!(
            no["error"]["code"].as_str(),
            Some("repository-busy" | "change-busy")
        ),
        "{no}"
    );
    let later = change(&fx.path, &["restack", &two, "--onto", &one], 2);
    assert_eq!(later["error"]["code"], "follows-cycle", "{later}");
}

#[test]
fn restack_names_the_changes_that_a_prefix_fits() {
    let fx = fixture();
    let (low, _) = saved(&fx, "low", None);
    let (up, _) = saved(&fx, "up", None);
    // a second open change whose id starts like the first one
    let last = if low.ends_with('0') { "1" } else { "0" };
    let twin = format!("{}{last}", &low[..low.len() - 1]);
    for leaf in ["head", "meta"] {
        let at = reference(&fx, &low, leaf);
        let name = format!("refs/stw/changes/{twin}/{leaf}");
        git(&fx.path, &["update-ref", &name, &at]);
    }
    let prefix = &low[..low.len() - 1];
    let no = change(&fx.path, &["restack", &up, "--onto", prefix], 2);
    assert_eq!(no["error"]["code"], "ambiguous-id", "{no}");
    assert!(text(&no["error"]["message"]).contains(&twin), "{no}");
}

#[test]
fn start_does_not_record_a_closed_change() {
    let fx = fixture();
    let (low, head) = saved(&fx, "low", None);
    change(&fx.path, &["abandon", &low], 0);
    let (up, _) = saved(&fx, "up", Some(&head));
    assert_eq!(follows(&fx, &up), on(&low, "derived"));
}

#[test]
fn a_base_off_the_default_branch_is_told_from_one_on_it_in_one_list() {
    let fx = fixture();
    git(&fx.path, &["checkout", "-qb", "side"]);
    let side = commit(&fx.path, "side", "side\n", "side");
    git(&fx.path, &["checkout", "-q", "main"]);
    let old = git(&fx.path, &["rev-parse", "main"]);
    commit(&fx.path, "more", "more\n", "more");
    let (off, _) = saved(&fx, "off", Some(&side));
    let (on_main, _) = saved(&fx, "on-main", Some(&old));
    let listed = change(&fx.path, &["list"], 0);
    let of = |id: &str| {
        let rows = listed["data"]["items"].as_array().unwrap();
        rows.iter().find(|c| c["id"] == id).unwrap()["follows"].clone()
    };
    assert_eq!(of(&off), Value::Null);
    assert_eq!(of(&on_main), branch("refs/heads/main", "recorded"));
    forget(&fx, &on_main);
    assert_eq!(follows(&fx, &on_main), branch("refs/heads/main", "derived"));
}

#[test]
fn show_and_list_count_only_the_missing_work_of_the_target() {
    let fx = fixture();
    let (low, head) = saved(&fx, "low", None);
    let (up, _) = saved(&fx, "up", Some(&head));
    let behind = |id: &str, expected: Value| {
        let doc = change(&fx.path, &["show", id], 0);
        let listed = change(&fx.path, &["list"], 0);
        let item = listed["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap();
        for row in [&doc["data"]["change"], item] {
            assert_eq!(row.get("behind"), Some(&expected), "{row}");
        }
    };
    behind(&low, json!({"state": "current", "commits": 0}));
    behind(&up, json!({"state": "current", "commits": 0}));
    commit(&fx.path, "new", "new\n", "new");
    commit(&fx.path, "more", "more\n", "more");
    behind(&low, json!({"state": "behind", "commits": 2}));
    behind(&up, json!({"state": "current", "commits": 0}));
    let own = change(&fx.path, &["show", &low], 0);
    let ws = fx
        .path
        .join(own["data"]["change"]["worktree"]["path"].as_str().unwrap());
    commit(&ws, "extra", "one\n", "extra");
    behind(&up, json!({"state": "current", "commits": 0}));
    change(&ws, &["save", &low], 0);
    behind(&up, json!({"state": "behind", "commits": 1}));
    for args in [vec!["show", low.as_str()], vec!["list"]] {
        let out = String::from_utf8(stw(&fx.path, &args).stdout).unwrap();
        assert!(out.contains("behind 2"), "{out}");
    }
    git(&fx.path, &["branch", "side"]);
    legacy_link(&fx, &up, "refs/heads/side");
    git(&fx.path, &["branch", "-d", "side"]);
    behind(&up, json!({"state": "unknown", "commits": null}));
    let out = String::from_utf8(stw(&fx.path, &["show", &up]).stdout).unwrap();
    assert!(out.contains("behind ?"), "{out}");
}

#[test]
fn the_display_distinguishes_a_rewritten_and_a_closed_target() {
    let fx = fixture();
    let (low, _) = saved(&fx, "low", None);
    let (_, other) = saved(&fx, "other", None);
    let (up, _) = saved(&fx, "up", Some(&other));
    legacy_link(&fx, &up, &format!("change:{low}"));
    let check = |phase: &str| {
        let doc = change(&fx.path, &["show", &up], 0);
        assert_eq!(
            doc["data"]["change"]["behind"],
            json!({"state": phase, "commits": null})
        );
    };
    check("rewritten");
    change(&fx.path, &["abandon", &low], 0);
    check("abandoned");
    assert_eq!(
        change(&fx.path, &["show", &low], 0)["data"]["change"]["phase"],
        "abandoned"
    );
}

#[test]
fn a_landed_target_stays_named_and_an_unknown_base_has_no_count() {
    let fx = fixture();
    let (low, head) = saved(&fx, "low", None);
    let (up, _) = saved(&fx, "up", Some(&head));
    change(&fx.path, &["land", &low], 0);
    let shown = change(&fx.path, &["show", &up], 0);
    assert_eq!(
        change(&fx.path, &["show", &low], 0)["data"]["change"]["phase"],
        "landed"
    );
    assert_eq!(shown["data"]["change"]["follows"], on(&low, "recorded"));
    assert_eq!(
        shown["data"]["change"]["behind"],
        json!({"state": "landed", "commits": null})
    );
    let shown = String::from_utf8(stw(&fx.path, &["list"]).stdout).unwrap();
    assert!(shown.contains("(landed)"), "{shown}");

    git(&fx.path, &["checkout", "-qb", "side"]);
    let side = commit(&fx.path, "side", "side\n", "side");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (loose, _) = saved(&fx, "loose", Some(&side));
    let before = (state(&fx), reference(&fx, &loose, "meta"));
    let doc = change(&fx.path, &["show", &loose], 0);
    assert_eq!(doc["data"]["change"]["follows"], Value::Null);
    assert_eq!(doc["data"]["change"].get("behind"), Some(&Value::Null));
    assert_eq!(before, (state(&fx), reference(&fx, &loose, "meta")));
}

#[test]
fn the_branch_distance_starts_at_the_base_and_counts_every_merge_parent_once() {
    let fx = fixture();
    let (own, head) = saved(&fx, "own", None);
    git(&fx.path, &["branch", "topic", &head]);
    legacy_link(&fx, &own, "refs/heads/topic");
    let shown = || change(&fx.path, &["show", &own], 0)["data"]["change"]["behind"].clone();
    assert_eq!(shown(), json!({"state": "behind", "commits": 1}));
    commit(&fx.path, "new", "one\n", "independent");
    git(&fx.path, &["checkout", "-q", "topic"]);
    git(&fx.path, &["merge", "-q", "--no-ff", "-m", "join", "main"]);
    git(&fx.path, &["checkout", "-q", "main"]);
    assert_eq!(shown(), json!({"state": "behind", "commits": 3}));
    forget(&fx, &own);
    assert_eq!(follows(&fx, &own), branch("refs/heads/main", "derived"));
    assert_eq!(shown(), json!({"state": "behind", "commits": 1}));
}

#[test]
fn closed_changes_have_no_distance_as_their_branch_moves() {
    let fx = fixture();
    let (landed, _) = saved(&fx, "done", None);
    let (abandoned, _) = saved(&fx, "left", None);
    change(&fx.path, &["land", &landed], 0);
    change(&fx.path, &["abandon", &abandoned], 0);
    for file in ["later", "another"] {
        commit(&fx.path, file, "later\n", file);
        let listed = change(&fx.path, &["list", "--all"], 0);
        let rows = listed["data"]["items"].as_array().unwrap();
        for id in [&landed, &abandoned] {
            let shown = change(&fx.path, &["show", id], 0);
            let row = rows.iter().find(|row| row["id"] == id.as_str()).unwrap();
            for record in [&shown["data"]["change"], row] {
                assert_eq!(record["follows"], branch("refs/heads/main", "recorded"));
                assert_eq!(record.get("behind"), Some(&Value::Null), "{record}");
            }
            let out = String::from_utf8(stw(&fx.path, &["show", id]).stdout).unwrap();
            assert!(out.contains("refs/heads/main"), "{out}");
            assert!(!out.contains("behind "), "{out}");
        }
        let out = String::from_utf8(stw(&fx.path, &["list", "--all"]).stdout).unwrap();
        assert!(out.contains("done") && out.contains("left"), "{out}");
        assert!(!out.contains("(current)"), "{out}");
        assert!(!out.contains("(behind "), "{out}");
    }
}

#[test]
fn an_advanced_branch_in_a_shallow_clone_has_an_unknown_distance() {
    let fx = fixture();
    commit(&fx.path, "new", "new\n", "new");
    let clone = fx.path.parent().unwrap().join("shallow");
    let url = format!("file://{}", fx.path.display());
    git(
        &fx.path,
        &["clone", "-q", "--depth", "1", &url, clone.to_str().unwrap()],
    );
    assert_eq!(
        git(&clone, &["rev-parse", "--is-shallow-repository"]),
        "true"
    );
    let doc = change(&clone, &["start", "--name", "shallow"], 0);
    let id = text(&doc["change"]["id"]);
    commit(&clone, "next", "next\n", "next");
    let shown = change(&clone, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["behind"],
        json!({"state": "unknown", "commits": null})
    );
    assert_eq!(
        change(&clone, &["list"], 0)["data"]["items"][0]["behind"],
        shown["data"]["change"]["behind"]
    );
}

#[test]
fn list_shows_no_distance_for_a_current_or_unattached_change() {
    let fx = fixture();
    let (current, _) = saved(&fx, "current-name", None);
    git(&fx.path, &["checkout", "-qb", "side"]);
    let tip = commit(&fx.path, "side", "side\n", "side");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (other, _) = saved(&fx, "loose-name", Some(&tip));
    assert_eq!(
        follows(&fx, &current),
        branch("refs/heads/main", "recorded")
    );
    assert_eq!(follows(&fx, &other), Value::Null);
    let text = String::from_utf8(stw(&fx.path, &["list"]).stdout).unwrap();
    assert!(
        text.contains("current-name") && text.contains("loose-name"),
        "{text}"
    );
    assert!(!text.contains("(current)"), "{text}");
    assert!(!text.contains("(behind ?"), "{text}");
}

#[test]
fn the_same_tip_has_different_meanings_for_a_branch_and_a_lower_change() {
    let fx = fixture();
    let (low, tip) = saved(&fx, "lower", None);
    let (_, other) = saved(&fx, "other", None);
    let (first, _) = saved(&fx, "first", Some(&other));
    let (second, _) = saved(&fx, "second", Some(&other));
    git(&fx.path, &["branch", "side", &tip]);
    legacy_link(&fx, &first, "refs/heads/side");
    legacy_link(&fx, &second, &format!("change:{low}"));
    let list = change(&fx.path, &["list"], 0);
    let rows = list["data"]["items"].as_array().unwrap();
    let distance = |id: &str| rows.iter().find(|row| row["id"] == id).unwrap()["behind"].clone();
    assert_eq!(distance(&first), json!({"state": "behind", "commits": 1}));
    assert_eq!(
        distance(&second),
        json!({"state": "rewritten", "commits": null})
    );
}

#[test]
fn onto_moves_the_selected_suffix_and_undo_restores_the_link() {
    let fx = fixture();
    let (a, first) = saved(&fx, "lower", None);
    let (b, second) = saved(&fx, "middle", Some(&first));
    let (c, third) = saved(&fx, "upper", Some(&second));
    let (d, target) = saved(&fx, "other", None);
    let head = |id: &str| {
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{id}/head")],
        )
    };
    let preview = change(&fx.path, &["restack", &b, "--onto", &d, "--dry-run"], 0);
    assert_eq!(preview["stack"], json!([b, c]));
    assert_eq!(preview["follows"], on(&d, "recorded"));
    assert_eq!(head(&b), second);
    assert_eq!(follows(&fx, &b), on(&a, "recorded"));
    let moved = change(&fx.path, &["restack", &b, "--onto", &d], 0);
    assert_eq!(head(&a), first);
    assert_eq!(head(&d), target);
    assert_eq!(
        git(&fx.path, &["rev-parse", &format!("{}^", head(&b))]),
        target
    );
    assert_eq!(
        git(&fx.path, &["rev-parse", &format!("{}^", head(&c))]),
        head(&b)
    );
    assert_eq!(follows(&fx, &b), on(&d, "recorded"));
    change_undo(&fx, moved["operation"].as_str().unwrap());
    assert_eq!(follows(&fx, &b), on(&a, "recorded"));
    assert_eq!(
        git(&fx.path, &["rev-parse", &format!("{}^", head(&b))]),
        first
    );
    assert_eq!(
        git(&fx.path, &["rev-parse", &format!("{}^{{tree}}", head(&c))]),
        git(&fx.path, &["rev-parse", &format!("{third}^{{tree}}")])
    );
}

fn change_undo(fx: &Fx, id: &str) {
    super::local_review_autocarry::run(&fx.path, "terra-1", &["undo", id], 0);
}

#[test]
fn onto_can_change_just_the_record_and_undo_it() {
    let fx = fixture();
    let (a, first) = saved(&fx, "lower", None);
    git(&fx.path, &["branch", "side", &first]);
    let (b, second) = saved(&fx, "upper", Some(&first));
    let moved = change(&fx.path, &["restack", &b, "--onto", "side"], 0);
    assert_eq!(follows(&fx, &b), branch("refs/heads/side", "recorded"));
    change(
        &fx.path,
        &["label", &b, "add", "later", "--agent", "human"],
        0,
    );
    change_undo(&fx, moved["operation"].as_str().unwrap());
    assert_eq!(follows(&fx, &b), on(&a, "recorded"));
    assert_eq!(
        change(&fx.path, &["show", &b], 0)["data"]["change"]["labels"],
        json!(["later"])
    );
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{b}/head")]
        ),
        second
    );
}

fn interrupted_link_undo(point: &str) -> (Fx, String, String) {
    let fx = fixture();
    let (a, first) = saved(&fx, "lower", None);
    git(&fx.path, &["branch", "side", &first]);
    let (b, _) = saved(&fx, "upper", Some(&first));
    let moved = change(&fx.path, &["restack", &b, "--onto", "side"], 0);
    change(
        &fx.path,
        &["label", &b, "add", "later", "--agent", "human"],
        0,
    );
    let stopped = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", point)
        .env("STW_ACTOR", "terra-1")
        .args(["undo", moved["operation"].as_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(stopped.status.code(), None, "{stopped:?}");
    (fx, a, b)
}

fn link_undo_record(fx: &Fx) -> (std::path::PathBuf, Value) {
    std::fs::read_dir(fx.path.join(".git/stw/journal"))
        .unwrap()
        .filter_map(|item| {
            let path = item.unwrap().path();
            if !path.file_name()?.to_str()?.ends_with(".refs.json") {
                return None;
            }
            let doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            (doc["command"] == "undo").then_some((path, doc))
        })
        .next()
        .expect("prepared undo")
}

#[test]
fn a_link_undo_resumes_with_the_later_label() {
    for point in ["after-prepare", "after-refs"] {
        let (fx, a, b) = interrupted_link_undo(point);
        if point == "after-prepare" {
            // The prepared journal holds the source, but nothing references its merged destination yet.
            let (_, undo) = link_undo_record(&fx);
            let oid = undo["refs"][0]["after"].as_str().unwrap();
            let blob = fx.path.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
            assert!(blob.is_file());
            git(&fx.path, &["prune", "--expire=now"]);
            assert!(!blob.exists(), "the merged blob must be pruned");
            super::local_review_autocarry::run(&fx.path, "terra-1", &["undo", "--dry-run"], 0);
            assert!(!blob.exists(), "preview wrote the merged record");
        }
        super::local_review_autocarry::run(&fx.path, "terra-1", &["undo"], 0);
        assert_eq!(follows(&fx, &b), on(&a, "recorded"));
        assert_eq!(
            change(&fx.path, &["show", &b], 0)["data"]["change"]["labels"],
            json!(["later"])
        );
        super::local_review_autocarry::run(&fx.path, "terra-1", &["redo"], 0);
        assert_eq!(follows(&fx, &b), branch("refs/heads/side", "recorded"));
    }
}

#[test]
fn a_link_undo_refuses_a_change_outside_the_facts() {
    let fx = fixture();
    let (_, first) = saved(&fx, "lower", None);
    git(&fx.path, &["branch", "side", &first]);
    let (b, _) = saved(&fx, "upper", Some(&first));
    let moved = change(&fx.path, &["restack", &b, "--onto", "side"], 0);
    let mut meta = record(&fx, &b);
    meta["extra"] = json!("keep this field");
    replace_meta(&fx, &b, meta.clone());
    let refused = super::local_review_autocarry::run(
        &fx.path,
        "terra-1",
        &["undo", moved["operation"].as_str().unwrap()],
        2,
    );
    assert_eq!(refused["error"]["code"], "moved-since", "{refused}");
    assert_eq!(record(&fx, &b), meta);
}

#[test]
fn a_link_undo_refuses_a_forged_target_even_when_the_blob_exists() {
    let (fx, _, b) = interrupted_link_undo("after-prepare");
    let (file, mut undo) = link_undo_record(&fx);
    let before = reference(&fx, &b, "meta");
    // A real blob of this change, but restoring it would discard the later label.
    let target = fx
        .path
        .join(".git/stw/journal")
        .join(format!("{}.refs.json", undo["undo_of"].as_str().unwrap()));
    let doc: Value = serde_json::from_slice(&fs::read(target).unwrap()).unwrap();
    let wrong = doc["refs"][0]["before"].as_str().unwrap();
    assert_eq!(git(&fx.path, &["cat-file", "-t", wrong]), "blob");
    assert_ne!(undo["refs"][0]["after"], wrong);
    undo["refs"][0]["after"] = json!(wrong);
    fs::write(&file, undo.to_string()).unwrap();
    let refused = super::local_review_autocarry::run(&fx.path, "terra-1", &["undo"], 1);
    assert_eq!(refused["error"]["code"], "damaged-record", "{refused}");
    assert_eq!(reference(&fx, &b, "meta"), before);
}

#[test]
fn a_later_parent_or_base_blocks_an_old_link_undo() {
    for replay in [false, true] {
        let fx = fixture();
        let (_, first) = saved(&fx, "lower", None);
        git(&fx.path, &["branch", "side", &first]);
        git(&fx.path, &["branch", "another", &first]);
        let (b, _) = saved(&fx, "upper", Some(&first));
        let moved = change(&fx.path, &["restack", &b, "--onto", "side"], 0);
        if replay {
            git(&fx.path, &["checkout", "-q", "side"]);
            commit(&fx.path, "later", "later\n", "Advance side");
            git(&fx.path, &["checkout", "-q", "main"]);
            change(&fx.path, &["restack", &b], 0);
        } else {
            change(&fx.path, &["restack", &b, "--onto", "another"], 0);
        }
        let before = record(&fx, &b);
        let refused = super::local_review_autocarry::run(
            &fx.path,
            "terra-1",
            &["undo", moved["operation"].as_str().unwrap()],
            2,
        );
        assert_eq!(refused["error"]["code"], "moved-since", "{refused}");
        assert_eq!(record(&fx, &b), before);
    }
}

#[test]
fn a_link_undo_refuses_a_rewritten_record_or_a_multi_fact_edit() {
    for rewrite_history in [true, false] {
        let fx = fixture();
        let (_, first) = saved(&fx, "lower", None);
        git(&fx.path, &["branch", "side", &first]);
        let (b, _) = saved(&fx, "upper", Some(&first));
        let moved = change(&fx.path, &["restack", &b, "--onto", "side"], 0);
        let id = moved["operation"].as_str().unwrap();
        if rewrite_history {
            rewrite(&fx, &b, |facts| facts[0]["at"] = json!(1));
        } else {
            // Simulate an older run that journaled another fact together with the link.
            change(
                &fx.path,
                &["label", &b, "add", "first", "--agent", "human"],
                0,
            );
            let name = format!("refs/stw/changes/{b}/meta");
            let tip = git(&fx.path, &["rev-parse", &name]);
            let path = fx
                .path
                .join(".git/stw/journal")
                .join(format!("{id}.refs.json"));
            let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            doc["refs"][0]["after"] = json!(tip);
            fs::write(path, doc.to_string()).unwrap();
            change(
                &fx.path,
                &["label", &b, "add", "next", "--agent", "human"],
                0,
            );
        }
        let before = record(&fx, &b);
        let refused = super::local_review_autocarry::run(&fx.path, "terra-1", &["undo", id], 1);
        assert_eq!(refused["error"]["code"], "moved-since", "{refused}");
        assert_eq!(record(&fx, &b), before);
    }
}

#[test]
fn repair_finds_the_parent_after_a_manual_rebase_and_refuses_two_matching_targets() {
    let fx = fixture();
    let (a, first) = saved(&fx, "lower", None);
    let (b, _) = saved(&fx, "upper", Some(&first));
    let (d, target) = saved(&fx, "other", None);
    let doc = change(&fx.path, &["show", &b], 0);
    let ws = fx
        .path
        .join(doc["data"]["change"]["worktree"]["path"].as_str().unwrap());
    git(&ws, &["rebase", "--onto", &target, &first]);
    change(&ws, &["save", &b], 0);
    assert_eq!(follows(&fx, &b), on(&a, "recorded"));
    git(&fx.path, &["branch", "alias", &target]);
    let no = change(&fx.path, &["repair", &b], 2);
    assert_eq!(no["error"]["code"], "ambiguous-base", "{no}");
    assert_eq!(follows(&fx, &b), on(&a, "recorded"));
    git(&fx.path, &["branch", "-m", "alias", "other-name"]);
    git(&fx.path, &["branch", "-f", "other-name", "main"]);
    let plan = change(&fx.path, &["repair", &b, "--dry-run"], 0);
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["follows"],
        on(&d, "recorded")
    );
    assert_eq!(follows(&fx, &b), on(&a, "recorded"));
    change(&fx.path, &["repair", &b], 0);
    assert_eq!(follows(&fx, &b), on(&d, "recorded"));
}

#[test]
fn onto_rejects_a_closed_target_without_touching_the_child() {
    let fx = fixture();
    let (a, _) = saved(&fx, "lower", None);
    let (b, _) = saved(&fx, "upper", None);
    change(&fx.path, &["abandon", &a], 0);
    let before = state(&fx);
    let no = change(&fx.path, &["restack", &b, "--onto", &a], 1);
    assert!(
        no["error"]["message"].as_str().unwrap().contains(&a),
        "{no}"
    );
    assert_eq!(state(&fx), before);
}

#[test]
fn onto_previews_and_keeps_a_conflict_against_a_branch() {
    let fx = fixture();
    let (a, _) = saved(&fx, "file", None);
    git(&fx.path, &["checkout", "-qb", "release"]);
    commit(&fx.path, "file", "other\n", "Upstream");
    git(&fx.path, &["checkout", "-q", "main"]);
    let before = state(&fx);
    let plan = change(
        &fx.path,
        &["restack", &a, "--onto", "release", "--dry-run"],
        0,
    );
    assert_eq!(plan["conflicts"][0]["path"], "file", "{plan}");
    assert_eq!(state(&fx), before);
    let moved = change(&fx.path, &["restack", &a, "--onto", "release"], 0);
    assert_eq!(moved["conflicts"], plan["conflicts"]);
    assert_eq!(follows(&fx, &a), branch("refs/heads/release", "recorded"));
    change_undo(&fx, moved["operation"].as_str().unwrap());
    assert_eq!(follows(&fx, &a), branch("refs/heads/main", "recorded"));
}

#[test]
fn onto_refuses_to_drop_work_that_no_change_owns() {
    let fx = fixture();
    let (_, first) = saved(&fx, "lower", None);
    git(&fx.path, &["checkout", "-qb", "private", &first]);
    let extra = commit(&fx.path, "mine", "keep me\n", "No Change");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (b, _) = saved(&fx, "upper", Some(&extra));
    let before = state(&fx);
    for args in [
        vec!["restack", &b, "--onto", "main", "--dry-run"],
        vec!["restack", &b, "--onto", "main"],
    ] {
        let no = change(&fx.path, &args, 2);
        assert_eq!(no["error"]["code"], "base-not-landed", "{no}");
        assert_eq!(state(&fx), before);
    }
}

#[test]
fn moving_back_to_a_previous_parent_writes_a_new_head() {
    let fx = fixture();
    let (a, first) = saved(&fx, "lower", None);
    let (b, original) = saved(&fx, "upper", Some(&first));
    let (d, _) = saved(&fx, "other", None);
    change(&fx.path, &["restack", &b, "--onto", &d], 0);
    // Model earlier heads with the same tree, parent and message for each
    // possible committer second during the next command.
    let raw = git(&fx.path, &["cat-file", "commit", &original]);
    let line = raw.lines().find(|l| l.starts_with("committer ")).unwrap();
    let (identity, zone) = line.rsplit_once(' ').unwrap();
    let (identity, _) = identity.rsplit_once(' ').unwrap();
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let file = fx.path.join(".git/earlier-head");
    let mut previous = Vec::new();
    for second in start..start + 30 {
        let body = raw.replace(line, &format!("{identity} {second} {zone}"));
        fs::write(&file, format!("{body}\n")).unwrap();
        previous.push(git(
            &fx.path,
            &["hash-object", "-t", "commit", "-w", file.to_str().unwrap()],
        ));
    }
    rewrite(&fx, &b, |facts| {
        let at = facts
            .iter()
            .position(|f| f["k"] == "edge" && f["old"] == original)
            .unwrap();
        let mut from = original.clone();
        let mut history = Vec::new();
        let mut number = facts
            .iter()
            .filter_map(|f| f["number"].as_u64())
            .max()
            .unwrap_or(0);
        for to in previous.iter().filter(|oid| **oid != original) {
            number += 1;
            history.push(
                json!({"k":"edge","kind":"amend","old":from,"new":to,"number":number,"at":1}),
            );
            from = to.clone();
        }
        facts[at]["old"] = json!(from);
        facts.splice(at..at, history);
    });
    let back = change(&fx.path, &["restack", &b, "--onto", &a], 0);
    let head = git(
        &fx.path,
        &["rev-parse", &format!("refs/stw/changes/{b}/head")],
    );
    assert!(!previous.contains(&head), "{head}");
    change_undo(&fx, back["operation"].as_str().unwrap());
    assert_eq!(follows(&fx, &b), on(&d, "recorded"));
}

#[test]
fn onto_two_undos_and_redo_follow_the_restored_heads() {
    let fx = fixture();
    let (a, first) = saved(&fx, "lower", None);
    let (b, _) = saved(&fx, "upper", Some(&first));
    let (d, _) = saved(&fx, "other", None);
    let moved = change(&fx.path, &["restack", &b, "--onto", &d], 0);
    let doc = change(&fx.path, &["show", &d], 0);
    let ws = fx
        .path
        .join(doc["data"]["change"]["worktree"]["path"].as_str().unwrap());
    commit(&ws, "later", "later\n", "More");
    change(&ws, &["save", &d], 0);
    let again = change(&fx.path, &["restack", &b], 0);
    change_undo(&fx, again["operation"].as_str().unwrap());
    change_undo(&fx, moved["operation"].as_str().unwrap());
    assert_eq!(follows(&fx, &b), on(&a, "recorded"));
    super::local_review_autocarry::run(&fx.path, "terra-1", &["redo"], 0);
    assert_eq!(follows(&fx, &b), on(&d, "recorded"));
}

#[test]
fn repair_prefers_the_local_default_branch_even_after_it_advances() {
    for (advance, remote) in [(true, false), (false, true), (true, true)] {
        let fx = fixture();
        let (_, first) = saved(&fx, "lower", None);
        let (b, _) = saved(&fx, "upper", Some(&first));
        let doc = change(&fx.path, &["show", &b], 0);
        let ws = fx
            .path
            .join(doc["data"]["change"]["worktree"]["path"].as_str().unwrap());
        git(&ws, &["rebase", "--onto", "main", &first]);
        change(&ws, &["save", &b], 0);
        if remote {
            git(
                &fx.path,
                &["update-ref", "refs/remotes/origin/main", "main"],
            );
        }
        if advance {
            commit(&fx.path, "later", "later\n", "More");
        }
        change(&fx.path, &["repair", &b], 0);
        assert_eq!(follows(&fx, &b), branch("refs/heads/main", "recorded"));
    }
}

#[test]
fn onto_undo_after_resolution_restores_the_original_link() {
    let fx = fixture();
    let (a, first) = saved(&fx, "lower", None);
    let (b, second) = saved(&fx, "file", Some(&first));
    let (c, _) = saved(&fx, "upper", Some(&second));
    git(&fx.path, &["checkout", "-qb", "release"]);
    commit(&fx.path, "file", "other\n", "Upstream");
    git(&fx.path, &["checkout", "-q", "main"]);
    let moved = change(&fx.path, &["restack", &b, "--onto", "release"], 0);
    change(&fx.path, &["resolve", &c], 0);
    let doc = change(&fx.path, &["show", &b], 0);
    let ws = fx
        .path
        .join(doc["data"]["change"]["worktree"]["path"].as_str().unwrap());
    super::change_resolve::solve(&ws, "file", "solved\n");
    let done = change(&fx.path, &["resolve", &b, "--done"], 0);
    change_undo(&fx, done["operation"].as_str().unwrap());
    change_undo(&fx, moved["operation"].as_str().unwrap());
    assert_eq!(follows(&fx, &b), on(&a, "recorded"));
    super::local_review_autocarry::run(&fx.path, "terra-1", &["redo"], 0);
    assert_eq!(follows(&fx, &b), branch("refs/heads/release", "recorded"));
}

#[test]
fn onto_refuses_a_fork_without_suggesting_a_move_of_the_whole_line() {
    let fx = fixture();
    let (a, first) = saved(&fx, "lower", None);
    saved(&fx, "left", Some(&first));
    saved(&fx, "right", Some(&first));
    let before = state(&fx);
    let no = change(&fx.path, &["restack", &a, "--onto", "main"], 2);
    assert_eq!(no["error"]["code"], "branched-stack");
    assert!(
        no["error"]["message"].as_str().unwrap().contains("--onto"),
        "{no}"
    );
    assert_eq!(state(&fx), before);
}
