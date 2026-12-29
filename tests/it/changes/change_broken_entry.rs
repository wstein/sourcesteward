//! One broken entry blocks only itself: a head that occurs twice in the edges of one Change stops the
//! operations on that Change and is a warning line elsewhere. And `save` does not write such an edge.
use std::{fs, path::Path, process::Command};

use serde_json::{json, Value};

use super::change::{commit, fixture, git, json as change, record, start};
use crate::common::Fx;

fn review(repo: &Path, agent: &str, args: &[&str], exit: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env_remove("STW_MODEL")
        .arg("review")
        .args(args)
        .args(["--as", agent, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

/// A Change with two saved commits; returns its id, worktree and the first head.
fn two_saved(fx: &Fx) -> (String, std::path::PathBuf, String) {
    let (id, ws) = start(&fx.path);
    let first = commit(&ws, "one.txt", "one\n", "Work one");
    change(&ws, &["save", &id], 0);
    commit(&ws, "two.txt", "two\n", "Work two");
    change(&ws, &["save", &id], 0);
    (id, ws, first)
}

/// Writes the entry as the real case left it: the last edge goes back to the head of the first one.
/// `reference` is the meta ref of the entry. Returns the doubled head.
fn corrupt(fx: &Fx, reference: &str) -> String {
    let blob = git(&fx.path, &["cat-file", "blob", reference]);
    let mut doc: Value = serde_json::from_str(&blob).unwrap();
    let edges: Vec<Value> = doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["k"] == "edge")
        .cloned()
        .collect();
    let (first, last) = (&edges[0]["new"], &edges[edges.len() - 1]["new"]);
    let doubled = first.as_str().unwrap().to_string();
    let number = edges
        .iter()
        .filter_map(|edge| edge["number"].as_u64())
        .max()
        .unwrap_or(0)
        + 1;
    doc["facts"].as_array_mut().unwrap().push(json!({
        "k": "edge", "old": last, "new": first, "kind": "rewrite", "number": number,
        "detected": false, "origin": "work", "supersedes": false
    }));
    let file = fx.path.join("corrupt-meta.json");
    fs::write(&file, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();
    let written = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", reference, &written]);
    fs::remove_file(&file).unwrap();
    doubled
}

fn warnings(doc: &Value) -> Vec<String> {
    doc["notices"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|w| w["message"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_closed_entry_with_a_doubled_head_does_not_block_other_changes() {
    let fx = fixture();
    let (broken, _, _) = two_saved(&fx);
    change(&fx.path, &["abandon", &broken], 0);
    let doubled = corrupt(&fx, &format!("refs/stw/recovery/{broken}/meta"));
    let (other, ws, _) = two_saved(&fx);
    // review start of the other Change appends an entry and checks the uniqueness of its head
    review(&ws, "terra-1", &["start", &other], 0);
    let status = review(&ws, "terra-1", &["status", &other], 0);
    assert_eq!(status["data"]["items"][0]["id"], other);
    review(&ws, "terra-1", &["check", &other], 1);
    // carry on the other Change reaches the same uniqueness check
    let (first, second) = {
        let versions = &status["data"]["items"][0]["patch_sets"];
        (
            versions[0]["head"].as_str().unwrap().to_string(),
            versions[1]["head"].as_str().unwrap().to_string(),
        )
    };
    let carried = review(
        &ws,
        "opus-1",
        &["carry", "--from", &first, "--to", &second],
        1,
    );
    assert_ne!(carried["code"], "incomplete", "{carried}");
    // the Change itself is named in the error, with the doubled head and where to look
    let own = review(&ws, "terra-1", &["status", &broken], 3);
    let message = own["error"]["message"].as_str().unwrap();
    assert!(message.contains(&broken), "{message}");
    assert!(message.contains(&doubled), "{message}");
    assert!(message.contains("refs/stw/recovery"), "{message}");
}

#[test]
fn a_live_entry_with_a_doubled_head_is_a_warning_line_in_review_status() {
    let fx = fixture();
    let (broken, _, _) = two_saved(&fx);
    let doubled = corrupt(&fx, &format!("refs/stw/changes/{broken}/meta"));
    let (other, ws, _) = two_saved(&fx);
    review(&ws, "terra-1", &["start", &other], 0);
    // without an ID, from the worktree of the other Change
    let doc = review(&ws, "terra-1", &["status"], 0);
    assert_eq!(doc["data"]["items"][0]["id"], other);
    let rows = warnings(&doc);
    assert_eq!(rows.len(), 1, "{doc}");
    assert!(
        rows[0].contains(&broken) && rows[0].contains(&doubled),
        "{rows:?}"
    );
    // --all lists the readable Changes and the warning
    let all = review(&ws, "terra-1", &["status", "--all"], 0);
    assert_eq!(all["data"]["items"].as_array().unwrap().len(), 1, "{all}");
    assert_eq!(all["data"]["total"], 2, "{all}");
    assert_eq!(warnings(&all), rows);
    // the text form carries the line
    let text = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .env_remove("STW_MODEL")
        .args(["review", "status", "--as", "terra-1"])
        .output()
        .unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.starts_with(&format!("Warning: Change {broken}")),
        "{text}"
    );
    // the inbox keeps working
    let inbox = review(&ws, "terra-1", &["inbox"], 0);
    assert_eq!(warnings(&inbox), rows);
    // the Change itself fails, with its ID
    let own = review(&ws, "terra-1", &["status", &broken], 3);
    assert!(
        own["error"]["message"].as_str().unwrap().contains(&broken),
        "{own}"
    );
    // the Change list still reads every entry
    let list = change(&fx.path, &["--all"], 0);
    assert!(list.to_string().contains(&broken), "{list}");
}

#[test]
fn save_after_a_reset_to_an_earlier_head_writes_no_second_edge_to_it() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    let before = record(&fx, &id);
    git(&ws, &["reset", "--hard", &first]);
    let refused = change(&ws, &["save", &id], 1);
    assert_eq!(refused["error"]["code"], "head-seen-before", "{refused}");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&first) && message.contains(&saved),
        "{message}"
    );
    assert_eq!(record(&fx, &id), before);
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{id}/head")]
        ),
        saved
    );
    // the way on: back to the recorded head, new work on top
    git(&ws, &["reset", "--hard", &saved]);
    let third = commit(&ws, "three.txt", "three\n", "Work three");
    change(&ws, &["save", &id], 0);
    let doc = record(&fx, &id);
    let heads: Vec<&str> = doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["k"] == "edge")
        .map(|f| f["new"].as_str().unwrap())
        .collect();
    assert_eq!(heads.last(), Some(&third.as_str()));
    let mut unique = heads.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), heads.len(), "{heads:?}");
}

#[test]
fn an_ordinary_save_chain_never_repeats_a_head() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    git(
        &ws,
        &["commit", "-q", "--amend", "-m", "Work two, reworded"],
    );
    change(&ws, &["save", &id], 0);
    commit(&ws, "three.txt", "three\n", "Work three");
    change(&ws, &["save", &id], 0);
    let doc = record(&fx, &id);
    let mut heads: Vec<String> = doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["k"] == "edge")
        .map(|f| f["new"].as_str().unwrap().to_string())
        .collect();
    let count = heads.len();
    heads.sort_unstable();
    heads.dedup();
    assert_eq!(heads.len(), count);
    let status = review(&ws, "terra-1", &["status", &id], 0);
    assert!(status.get("warnings").is_none(), "{status}");
}

#[test]
fn a_gate_does_not_skip_an_unreadable_parent_of_the_stack() {
    let fx = fixture();
    let (parent, parent_ws, _) = two_saved(&fx);
    let parent_head = git(&parent_ws, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &parent], 0);
    review(
        &fx.path,
        "sol-1",
        &[
            "comment",
            "--head",
            &parent_head,
            "--file",
            "one.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Fix parent",
        ],
        0,
    );
    let doc = change(
        &fx.path,
        &["start", "--name", "Child", "--base", &parent_head],
        0,
    );
    let id = doc["change"]["id"].as_str().unwrap().to_string();
    let ws = std::path::PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    let head = commit(&ws, "child.txt", "child\n", "Child patch");
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-2", &["start", &id], 0);
    let reason = fx.path.join("reason-child");
    fs::write(&reason, "Reviewed exact child patch").unwrap();
    review(
        &fx.path,
        "sol-2",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(
        review(&fx.path, "terra-2", &["check", &id], 1)["code"],
        "stack-blocked"
    );
    // the parent entry breaks: the check cannot say that the stack is free
    corrupt(&fx, &format!("refs/stw/changes/{parent}/meta"));
    let refused = review(&fx.path, "terra-2", &["check", &id], 3);
    assert_eq!(refused["code"], "incomplete", "{refused}");
    assert!(
        refused["message"].as_str().unwrap().contains(&parent),
        "{refused}"
    );
}

#[test]
fn an_unreadable_record_is_a_warning_line_too() {
    let fx = fixture();
    let (broken, _, _) = two_saved(&fx);
    let file = fx.path.join("not-json");
    fs::write(&file, "this is not json\n").unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    fs::remove_file(&file).unwrap();
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{broken}/meta"),
            &blob,
        ],
    );
    let (other, ws, _) = two_saved(&fx);
    review(&ws, "terra-1", &["start", &other], 0);
    let all = review(&ws, "terra-1", &["status", "--all"], 0);
    let rows = warnings(&all);
    assert_eq!(rows.len(), 1, "{all}");
    assert!(
        rows[0].starts_with(&format!("Change {broken}: ")),
        "{rows:?}"
    );
}

#[test]
fn a_reset_to_the_base_is_saved_once_and_the_chain_stays_readable() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    let base = record(&fx, &id)["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["k"] == "base")
        .map(|f| f["v"].as_str().unwrap().to_string())
        .unwrap();
    git(&ws, &["reset", "--hard", &base]);
    change(&ws, &["save", &id], 0);
    commit(&ws, "again.txt", "again\n", "Work again");
    change(&ws, &["save", &id], 0);
    review(&ws, "terra-1", &["status", &id], 0);
    // the base is an earlier head now like any other
    git(&ws, &["reset", "--hard", &base]);
    let refused = change(&ws, &["save", &id], 1);
    assert_eq!(refused["error"]["code"], "head-seen-before", "{refused}");
}

#[test]
fn abandon_and_land_after_a_reset_to_an_earlier_head_refuse_and_leave_the_entry_readable() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let before = record(&fx, &id);
    git(&ws, &["reset", "--hard", &first]);
    let abandon = change(&fx.path, &["abandon", &id], 1);
    assert_eq!(abandon["error"]["code"], "head-seen-before", "{abandon}");
    let land = change(&fx.path, &["land", &id], 1);
    assert_eq!(land["error"]["code"], "commits-would-drop", "{land}");
    assert_eq!(record(&fx, &id), before);
    review(&fx.path, "terra-1", &["status", &id], 0);
}

#[test]
fn a_change_next_to_a_broken_entry_stays_clear() {
    let fx = fixture();
    let (broken, _, _) = two_saved(&fx);
    let (lone, _, _) = two_saved(&fx);
    review(&fx.path, "terra-1", &["start", &lone], 0);
    let lone_head = record(&fx, &lone)["facts"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|f| f["k"] == "edge")
        .map(|f| f["new"].as_str().unwrap().to_string())
        .unwrap();
    let reason = fx.path.join("reason-lone");
    fs::write(&reason, "Reviewed exact patch").unwrap();
    let body = reason.to_str().unwrap();
    review(
        &fx.path,
        "sol-9",
        &[
            "post",
            "--head",
            &lone_head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            body,
        ],
        0,
    );
    let before = review(&fx.path, "terra-1", &["check", &lone], 0);
    corrupt(&fx, &format!("refs/stw/changes/{broken}/meta"));
    let after = review(&fx.path, "terra-1", &["check", &lone], 0);
    assert_eq!(after["judgment"], before["judgment"], "{after}");
    assert_eq!(after["submittable"], true, "{after}");
}

/// A stacked Change with a CLEAR on its head: starts at `base`, reviewed by `agent`.
fn stacked(fx: &Fx, base: &str, name: &str, agent: &str) -> (String, String) {
    let doc = change(&fx.path, &["start", "--name", name, "--base", base], 0);
    let id = doc["change"]["id"].as_str().unwrap().to_string();
    let ws = std::path::PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    let head = commit(&ws, &format!("{name}.txt"), "x\n", name);
    change(&ws, &["save", &id], 0);
    review(&fx.path, agent, &["start", &id], 0);
    let reason = fx.path.join(format!("reason-{name}"));
    fs::write(&reason, "Reviewed exact patch").unwrap();
    let body = reason.to_str().unwrap();
    review(
        &fx.path,
        "sol-9",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            body,
        ],
        0,
    );
    (id, head)
}

#[test]
fn a_broken_grandparent_blocks_the_check_of_the_child_for_both_kinds_of_breakage() {
    let fx = fixture();
    let (grand, gws, _) = two_saved(&fx);
    let grand_head = git(&gws, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &grand], 0);
    review(
        &fx.path,
        "sol-1",
        &[
            "comment",
            "--head",
            &grand_head,
            "--file",
            "one.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Fix grandparent",
        ],
        0,
    );
    let (_, parent_head) = stacked(&fx, &grand_head, "parent", "terra-3");
    let (child, _) = stacked(&fx, &parent_head, "child", "terra-4");
    assert_eq!(
        review(&fx.path, "terra-4", &["check", &child], 1)["code"],
        "stack-blocked"
    );
    let meta = format!("refs/stw/changes/{grand}/meta");
    let good = git(&fx.path, &["rev-parse", &meta]);
    // a doubled head
    corrupt(&fx, &meta);
    assert_eq!(
        review(&fx.path, "terra-4", &["check", &child], 3)["code"],
        "incomplete"
    );
    // a record that is no JSON: only its head refs say that it holds the base
    git(&fx.path, &["update-ref", &meta, &good]);
    let file = fx.path.join("not-json");
    fs::write(&file, "nope\n").unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    fs::remove_file(&file).unwrap();
    git(&fx.path, &["update-ref", &meta, &blob]);
    let refused = review(&fx.path, "terra-4", &["check", &child], 3);
    assert_eq!(refused["code"], "incomplete", "{refused}");
    assert!(
        refused["message"].as_str().unwrap().contains(&grand),
        "{refused}"
    );
}

#[test]
fn abandon_with_a_head_ref_moved_outside_stw_says_so() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&ws, &["reset", "--hard", &first]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/head"), &base],
    );
    let refused = change(&fx.path, &["abandon", &id], 1);
    assert_eq!(refused["error"]["code"], "moved-since", "{refused}");
}

#[test]
fn reviewed_land_agrees_with_the_check_next_to_and_above_a_broken_entry() {
    let fx = fixture();
    // an unstacked Change next to a broken one: the check is clear and the reviewed land goes through
    let (broken, _, _) = two_saved(&fx);
    let (lone, lws, _) = two_saved(&fx);
    let lone_head = git(&lws, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &lone], 0);
    let reason = fx.path.join("reason-lone");
    fs::write(&reason, "Reviewed exact patch").unwrap();
    let body = reason.to_str().unwrap();
    review(
        &fx.path,
        "sol-9",
        &[
            "post",
            "--head",
            &lone_head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            body,
        ],
        0,
    );
    corrupt(&fx, &format!("refs/stw/changes/{broken}/meta"));
    review(&fx.path, "terra-1", &["check", &lone], 0);
    git(&fx.path, &["checkout", "-q", "--detach"]);
    let main = git(&fx.path, &["rev-parse", "refs/heads/main"]);
    let landed = change(
        &fx.path,
        &[
            "land",
            &lone,
            "--reviewed",
            "--expect-head",
            &lone_head,
            "--into",
            "refs/heads/main",
            "--expect-target",
            &main,
        ],
        0,
    );
    let step = &landed["data"]["items"][0]["changes"][0];
    assert_ne!(step["before"], step["after"], "{landed}");

    // a child of an unreadable parent: the check cannot say; the reviewed land needs a fast-forward of the target, which a stacked child is not
    // the parent stays on the old main: a detached HEAD would start at the new tip
    let started = change(&fx.path, &["start", "--name", "work", "--base", &main], 0);
    let parent = started["change"]["id"].as_str().unwrap().to_string();
    let pws = std::path::PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    commit(&pws, "one.txt", "one\n", "Work one");
    change(&pws, &["save", &parent], 0);
    let parent_head = git(&pws, &["rev-parse", "HEAD"]);
    let (child, child_head) = stacked(&fx, &parent_head, "child", "terra-4");
    corrupt(&fx, &format!("refs/stw/changes/{parent}/meta"));
    assert_eq!(
        review(&fx.path, "terra-4", &["check", &child], 3)["code"],
        "incomplete"
    );
    let main = git(&fx.path, &["rev-parse", "refs/heads/main"]);
    let refused = change(
        &fx.path,
        &[
            "land",
            &child,
            "--reviewed",
            "--expect-head",
            &child_head,
            "--into",
            "refs/heads/main",
            "--expect-target",
            &main,
        ],
        1,
    );
    assert_eq!(
        refused["error"]["code"], "reviewed-land-needs-fast-forward",
        "{refused}"
    );
}

#[test]
fn a_damaged_review_keeps_readable_changes_in_both_lists() {
    let fx = fixture();
    let (broken, _, _) = two_saved(&fx);
    let (other, _, _) = two_saved(&fx);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/review/{broken}/meta"),
            "HEAD",
        ],
    );
    let list = change(&fx.path, &["list", "--all"], 0);
    let status = review(&fx.path, "terra-1", &["status", "--all"], 0);
    for report in [&list, &status] {
        assert_eq!(report["data"]["total"], 2, "{report}");
        assert_eq!(report["data"]["items"].as_array().unwrap().len(), 1);
        assert_eq!(report["data"]["items"][0]["id"], other);
        assert!(
            report["notices"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n["changes"] == serde_json::json!([broken])
                    && n["message"].as_str().unwrap().contains("review")),
            "{report}"
        );
    }
}

fn install_record(fx: &Fx, id: &str, doc: &Value) {
    let path = fx.path.join("patch-set-meta.json");
    fs::write(&path, serde_json::to_vec_pretty(doc).unwrap()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", path.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
    fs::remove_file(path).unwrap();
}

#[test]
fn numbered_record_without_current_marker_names_the_migration() {
    let fx = fixture();
    let (id, _, _) = two_saved(&fx);
    let mut doc = record(&fx, &id);
    assert_eq!(doc["current"], 2, "{doc}");
    doc.as_object_mut().unwrap().remove("current");
    install_record(&fx, &id, &doc);
    let refused = change(&fx.path, &["show", &id], 1);
    assert_eq!(
        refused["error"]["code"], "record-migration-required",
        "{refused}"
    );
    assert!(
        refused["error"].to_string().contains("WI-0341"),
        "{refused}"
    );
    assert_eq!(record(&fx, &id), doc);
}

#[test]
fn saving_numbered_patch_sets_advances_the_current_marker() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    assert_eq!(record(&fx, &id)["current"], 2);
    commit(&ws, "three", "third\n", "feat: three");
    change(&ws, &["save", &id], 0);
    assert_eq!(record(&fx, &id)["current"], 3);
}

fn select_first(fx: &Fx, id: &str, ws: &Path, first: &str) {
    let latest = git(ws, &["rev-parse", "HEAD"]);
    let mut doc = record(fx, id);
    // Model a completed checkout. Its saved refs, local lease and checkout agree.
    git(ws, &["checkout", "-q", "--detach", first]);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{id}/head"),
            first,
            &latest,
        ],
    );
    let local = fx.path.join(format!(".git/stw/changes/{id}.json"));
    let mut lease: Value = serde_json::from_slice(&fs::read(&local).unwrap()).unwrap();
    lease["saved_head"] = json!(first);
    fs::write(local, serde_json::to_vec(&lease).unwrap()).unwrap();
    doc["current"] = json!(1);
    install_record(fx, id, &doc);
}

#[test]
fn current_marker_selects_an_earlier_saved_range_without_renumbering() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    select_first(&fx, &id, &ws, &first);
    let doc = record(&fx, &id);
    let viewed = change(&fx.path, &["show", &id], 0);
    let current = &viewed["data"]["change"];
    assert_eq!(current["current"], format!("{id}/1"), "{viewed}");
    assert_eq!(current["head"], first);
    assert_eq!(current["patch_sets"][1]["head"], latest);
    for suffix in ["/latest", "/2"] {
        let explicit = change(&fx.path, &["show", &format!("{id}{suffix}")], 0);
        assert_eq!(explicit["data"]["change"]["head"], latest);
    }
    let prior = change(&fx.path, &["show", &format!("{id}/-1")], 0);
    assert_eq!(prior["data"]["change"]["head"], first);
    let diff = super::change::stw(&fx.path, &["diff", &id]);
    assert!(diff.status.success(), "{diff:?}");
    let body = String::from_utf8(diff.stdout).unwrap();
    assert!(
        body.contains("one.txt") && !body.contains("two.txt"),
        "{body}"
    );
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(status["data"]["items"][0]["current"], format!("{id}/1"));
    let started = review(&fx.path, "terra-1", &["start", &id], 0);
    assert!(
        started["summary"].as_str().unwrap().ends_with("ps=1"),
        "{started}"
    );
    let plan = change(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["after"], first,
        "{plan}"
    );
    assert_eq!(record(&fx, &id), doc);
    commit(&ws, "three", "three\n", "feat: third");
    change(&ws, &["save", &id], 0);
    let saved = record(&fx, &id);
    assert_eq!(saved["current"], 3);
    let edge = saved["facts"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|f| f["k"] == "edge")
        .unwrap();
    assert_eq!(edge["predecessor"], format!("{id}/1"));
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(status["data"]["items"][0]["current"], format!("{id}/3"));
    let next_plan = change(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(
        next_plan["data"]["items"][0]["changes"][0]["after"],
        git(&ws, &["rev-parse", "HEAD"]),
        "{next_plan}"
    );
}

#[test]
fn current_marker_never_silently_selects_a_different_patch_set() {
    let fx = fixture();
    let (id, _ws, _) = two_saved(&fx);
    let mut doc = record(&fx, &id);
    for marker in [json!(99), json!("oops"), json!(0), Value::Null] {
        doc["current"] = marker;
        install_record(&fx, &id, &doc);
        let refused = change(&fx.path, &["diff", &id], 1);
        assert!(refused.to_string().contains("current"), "{refused}");
        assert_eq!(
            refused["error"]["next"],
            format!("git show refs/stw/changes/{id}/meta"),
            "{refused}"
        );
        assert_eq!(record(&fx, &id), doc);
    }
}

#[test]
fn current_marker_keeps_the_selected_base_on_save() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let target = commit(&fx.path, "upstream", "new base\n", "feat: upstream");
    git(&ws, &["rebase", "-q", "--onto", &target, &base]);
    change(&ws, &["save", &id, "--base", &target], 0);
    select_first(&fx, &id, &ws, &first);
    // Legacy edges inherited their base from the preceding facts.
    let mut doc = record(&fx, &id);
    let first_edge = doc["facts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|f| f["k"] == "edge")
        .unwrap();
    first_edge.as_object_mut().unwrap().remove("base");
    install_record(&fx, &id, &doc);
    let selected = change(&fx.path, &["show", &id], 0);
    assert_eq!(selected["data"]["change"]["base"], base);
    commit(&ws, "branch", "new line\n", "feat: branch");
    let saved = change(&fx.path, &["save", &id], 0);
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["base"], base,
        "{saved}"
    );
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["base"], base, "{saved} {shown}");
}

#[test]
fn external_head_remains_readable_and_savable_with_a_lease() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    let old = git(&ws, &["rev-parse", "HEAD"]);
    let new = commit(
        &ws,
        "external",
        "new\n",
        &format!("external\n\nStw-Id: {id}"),
    );
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{id}/head"),
            &new,
            &old,
        ],
    );
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["head"], new, "{shown}");
    let list = change(&fx.path, &["list"], 0);
    assert!(
        list["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == id),
        "{list}"
    );
    let refused = change(&ws, &["save", &id], 1);
    assert_eq!(refused["error"]["code"], "moved-since", "{refused}");
    let meta = git(
        &fx.path,
        &["rev-parse", &format!("refs/stw/changes/{id}/meta")],
    );
    let stale = change(&ws, &["save", &id, "--expect-head", &old], 1);
    assert_eq!(stale["error"]["code"], "moved-since", "{stale}");
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{id}/meta")]
        ),
        meta
    );
    change(&ws, &["save", &id, "--expect-head", &new], 0);
    let saved = change(&fx.path, &["show", &id], 0);
    assert_eq!(saved["data"]["change"]["head"], new, "{saved}");
    assert_eq!(
        saved["data"]["change"]["current"],
        format!("{id}/3"),
        "{saved}"
    );
}

#[test]
fn old_writer_record_is_refused_with_migration_guidance() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    let mut doc = record(&fx, &id);
    doc["current"] = json!(1);
    let edge = doc["facts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .rev()
        .find(|f| f["k"] == "edge")
        .unwrap()
        .as_object_mut()
        .unwrap();
    for key in ["number", "predecessor", "base", "command", "operation"] {
        edge.remove(key);
    }
    install_record(&fx, &id, &doc);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let meta = git(
        &fx.path,
        &["rev-parse", &format!("refs/stw/changes/{id}/meta")],
    );
    let shown = change(&fx.path, &["show", &id], 1);
    assert_eq!(
        shown["error"]["code"], "record-migration-required",
        "{shown}"
    );
    assert!(shown["error"].to_string().contains("WI-0341"), "{shown}");
    let list = change(&fx.path, &["list"], 0);
    assert!(list.to_string().contains("WI-0341"), "{list}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{id}/meta")]
        ),
        meta
    );
}

#[test]
fn selected_predecessor_supplies_review_carry_and_base() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    review(&fx.path, "terra-1", &["start", &id, "--ps", "1"], 0);
    let reason = fx.path.join("why-ps1");
    fs::write(&reason, "Reviewed exact work").unwrap();
    review(
        &fx.path,
        "sol-9",
        &[
            "post",
            "--historical",
            "--head",
            &first,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let upstream = commit(&fx.path, "upstream", "new\n", "upstream");
    git(&ws, &["rebase", "-q", "--onto", &upstream, &base]);
    change(&ws, &["save", &id, "--base", &upstream], 0);
    select_first(&fx, &id, &ws, &first);
    commit(&ws, "branch", "third\n", "third");
    change(&ws, &["save", &id], 0);
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    let sets = status["data"]["items"][0]["patch_sets"].as_array().unwrap();
    let current = sets.iter().find(|ps| ps["number"] == 4).unwrap();
    assert_eq!(current["base"]["value"], base, "{status}");
    assert_eq!(current["carry"]["possible"], false, "{status}");
}

#[test]
fn a_moved_ref_back_to_a_saved_head_is_reconciled_by_save() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    let head_ref = format!("refs/stw/changes/{id}/head");
    git(&fx.path, &["update-ref", &head_ref, &first, &latest]);
    change(&ws, &["save", &id, "--expect-head", &first], 0);
    assert_eq!(git(&fx.path, &["rev-parse", &head_ref]), latest);
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["current"],
        format!("{id}/2"),
        "{shown}"
    );
    change(&ws, &["save", &id], 0);
}

#[test]
fn review_start_refuses_an_externally_moved_saved_head() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{id}/head"),
            &first,
            &latest,
        ],
    );
    let refusal = review(&fx.path, "terra-1", &["start", &id], 1);
    assert_eq!(refusal["code"], "moved-since", "{refusal}");
    let result = super::change::stw(&fx.path, &["diff", &id]);
    assert!(!result.status.success(), "{result:?}");
}

#[test]
fn explicit_branch_diff_requires_recorded_membership_not_just_a_trailer() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    let branch = "refs/heads/recorded-work";
    git(&fx.path, &["update-ref", branch, &saved]);
    let good = super::change::stw(&fx.path, &["diff", branch]);
    assert!(good.status.success(), "{good:?}");
    let foreign = commit(
        &fx.path,
        "foreign",
        "unrelated\n",
        &format!("foreign\n\nStw-Id: {id}"),
    );
    git(&fx.path, &["update-ref", branch, &foreign]);
    let bad = super::change::stw(&fx.path, &["diff", branch]);
    assert!(!bad.status.success(), "{bad:?}");
}

#[test]
fn historical_diff_refuses_a_moved_ref_before_selecting_a_head() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    let branch = "refs/heads/addressed-test";
    git(&fx.path, &["update-ref", branch, &latest]);
    let address = format!("{id}/1");
    for selected in [address.as_str(), branch] {
        let output = super::change::stw(&fx.path, &["diff", selected]);
        assert!(output.status.success(), "{selected}: {output:?}");
    }
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{id}/head"),
            &first,
            &latest,
        ],
    );
    for selected in [address.as_str(), branch] {
        let output = super::change::stw(&fx.path, &["diff", selected]);
        assert!(!output.status.success(), "{selected}: {output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("moved"),
            "{selected}: {output:?}"
        );
    }
}

#[test]
fn a_moved_parent_does_not_make_its_child_look_ready_in_change_list() {
    let fx = fixture();
    let (parent, ws, first) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    let (child, _) = stacked(&fx, &latest, "child", "terra-3");
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{parent}/head"),
            &first,
            &latest,
        ],
    );
    let list = change(&fx.path, &["list"], 0);
    let row = list["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == child)
        .unwrap();
    assert_eq!(row["phase"], "unknown", "{list}");
}

#[test]
fn a_moved_parent_does_not_make_its_child_look_ready_in_change_show() {
    let fx = fixture();
    let (parent, ws, first) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    let (child, _) = stacked(&fx, &latest, "child", "terra-3");
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{parent}/head"),
            &first,
            &latest,
        ],
    );
    let shown = change(&fx.path, &["show", &child], 0);
    assert_eq!(shown["data"]["change"]["phase"], "unknown", "{shown}");
    let status = review(&fx.path, "terra-3", &["status", &child], 0);
    assert_eq!(status["data"]["items"][0]["phase"], "unknown", "{status}");
}

#[test]
fn an_old_parent_does_not_make_its_child_look_ready() {
    let fx = fixture();
    let (parent, ws, _) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    let (child, _) = stacked(&fx, &latest, "child", "terra-3");
    let mut doc = record(&fx, &parent);
    doc["facts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .rev()
        .find(|f| f["k"] == "edge")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("number");
    install_record(&fx, &parent, &doc);
    let shown = change(&fx.path, &["show", &child], 0);
    assert_eq!(shown["data"]["change"]["phase"], "unknown", "{shown}");
    let status = review(&fx.path, "terra-3", &["status", &child], 0);
    assert_eq!(status["data"]["items"][0]["phase"], "unknown", "{status}");
    let list = change(&fx.path, &["list"], 0);
    let row = list["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == child)
        .unwrap();
    assert_eq!(row["phase"], "unknown", "{list}");
}

#[test]
fn patch_address_show_and_diff_select_the_same_saved_range() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    let base = git(&ws, &["rev-parse", "HEAD~2"]);
    for (suffix, expected) in [
        ("/1", &first),
        ("/2", &latest),
        ("/latest", &latest),
        ("/-1", &first),
        ("~1", &first),
        ("/2^", &first),
        ("/2~2", &base),
        ("/1^", &base),
    ] {
        let address = format!("{id}{suffix}");
        let viewed = change(&fx.path, &["show", &address], 0);
        assert_eq!(viewed["data"]["change"]["head"], *expected, "{viewed}");
        let diff = super::change::stw(&fx.path, &["diff", &address]);
        assert!(diff.status.success(), "{diff:?}");
        let body = String::from_utf8(diff.stdout).unwrap();
        assert_eq!(
            body.contains("one.txt"),
            expected != &base,
            "{address} {body}"
        );
        assert_eq!(
            body.contains("two.txt"),
            expected == &latest,
            "{address} {body}"
        );
    }
    for bad in [
        "/0",
        "/-0",
        "/+1",
        "/01",
        "/-2",
        "/3",
        "/reviewed",
        "/landed",
        "/ps-1",
        "/1/2",
        "@release/1",
        "%1",
        "/1@a",
        "/1~x",
        "/latest^9",
    ] {
        let address = format!("{id}{bad}");
        for verb in ["show", "diff"] {
            let result = super::change::stw(&fx.path, &[verb, &address]);
            assert!(!result.status.success(), "{verb} {address}");
        }
    }
}

#[test]
fn patch_address_review_head_belongs_to_the_named_change() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    review(&fx.path, "terra-1", &["start", &id, "--ps", "1"], 0);
    let moving = format!("{id}/-1");
    let comment = review(
        &fx.path,
        "sol-9",
        &[
            "comment",
            "--head",
            &moving,
            "--file",
            "one.txt",
            "--line",
            "1",
            "--severity",
            "nit",
            "--text",
            "Check this",
        ],
        0,
    );
    assert_eq!(
        comment["data"]["items"][0]["changes"][0]["after"], first,
        "{comment}"
    );
    let finding = comment["data"]["items"][0]["changes"][0]["finding"]["id"]
        .as_str()
        .unwrap();
    review(
        &fx.path,
        "sol-9",
        &[
            "resolve",
            "--head",
            &moving,
            finding,
            "--withdrawn",
            "--note",
            "Withdrawn",
        ],
        0,
    );
    let reason = fx.path.join("why");
    fs::write(&reason, "Reviewed first patch").unwrap();
    let address = format!("{id}/1");
    let posted = review(
        &fx.path,
        "sol-9",
        &[
            "post",
            "--historical",
            "--head",
            &address,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(posted["entry"]["head"], first, "{posted}");
    assert!(
        posted["entry"]["line"]
            .as_str()
            .unwrap()
            .starts_with(&format!("Review: CLEAR head={first} ")),
        "{posted}"
    );
    let viewed = change(&fx.path, &["show", &format!("{id}/reviewed")], 0);
    assert_eq!(viewed["data"]["change"]["head"], first);
    let addressed = &viewed["data"]["change"];
    assert_eq!(addressed["review"]["code_review"], 2, "{viewed}");
    assert_eq!(addressed["size"]["value"]["commits"], 1, "{viewed}");
    let saved = change(&fx.path, &["show", &id], 0);
    assert_eq!(
        saved["data"]["change"]["size"]["value"]["commits"], 2,
        "{saved}"
    );
    assert!(
        saved["data"]["change"]["review"]["code_review"].is_null(),
        "{saved}"
    );
    assert_ne!(git(&ws, &["rev-parse", "HEAD"]), first);
}

#[test]
fn reviewed_address_selects_a_carried_clear_by_another_agent() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    let old = git(&ws, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reason = fx.path.join("carry-review-reason");
    fs::write(&reason, "Reviewed exact changes").unwrap();
    review(
        &fx.path,
        "sol-9",
        &[
            "post",
            "--head",
            &old,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    git(
        &ws,
        &[
            "commit",
            "--amend",
            "-m",
            &format!("Reworded\n\nStw-Id: {id}"),
        ],
    );
    change(&ws, &["save", &id], 0);
    let new = git(&ws, &["rev-parse", "HEAD"]);
    review(
        &fx.path,
        "sol-8",
        &["carry", "--msg-only", "--from", &old, "--to", &new],
        0,
    );
    let address = format!("{id}/reviewed");
    let shown = change(&fx.path, &["show", &address], 0);
    assert_eq!(shown["data"]["change"]["head"], new, "{shown}");
    let diff_json = change(&fx.path, &["diff", &address], 0);
    assert_eq!(diff_json["head"], new, "{diff_json}");
    let diff = super::change::stw(&fx.path, &["diff", &address]);
    assert!(diff.status.success(), "{diff:?}");
    assert!(
        String::from_utf8_lossy(&diff.stdout).contains("two.txt"),
        "{diff:?}"
    );
}

#[test]
fn reviewed_address_ignores_a_later_historical_self_vote() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    let reason = fx.path.join("why-self-vote");
    fs::write(&reason, "Reviewed patch").unwrap();
    for (number, historical) in [("1", true), ("2", false)] {
        review(&fx.path, "terra-1", &["start", &id, "--ps", number], 0);
        let address = format!("{id}/{number}");
        let mut args = vec![
            "post",
            "--head",
            address.as_str(),
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ];
        if historical {
            args.push("--historical");
        }
        review(&fx.path, "sol-9", &args, 0);
    }
    review(
        &fx.path,
        "terra-1",
        &[
            "post",
            "--head",
            &format!("{id}/1"),
            "--historical",
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let shown = change(&fx.path, &["show", &format!("{id}/reviewed")], 0);
    assert_eq!(shown["data"]["change"]["head"], latest, "{shown}");
    review(
        &fx.path,
        "sol-9",
        &[
            "post",
            "--head",
            &format!("{id}/2"),
            "--vote",
            "Code-Review=-1",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let older = change(&fx.path, &["show", &format!("{id}/reviewed")], 0);
    assert_eq!(
        older["data"]["change"]["current"],
        format!("{id}/1"),
        "{older}"
    );
}

#[test]
fn reviewed_address_keeps_clear_with_an_open_blocking_finding() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reason = fx.path.join("blocking-review-reason");
    fs::write(&reason, "Reviewed exact changes").unwrap();
    review(
        &fx.path,
        "sol-9",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    review(
        &fx.path,
        "sol-8",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "one.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Please inspect",
        ],
        0,
    );
    let shown = change(&fx.path, &["show", &format!("{id}/reviewed")], 0);
    assert_eq!(shown["data"]["change"]["head"], head, "{shown}");
    assert_eq!(
        shown["data"]["change"]["review"]["open"]["blocking"], 1,
        "{shown}"
    );
}

#[test]
fn reviewed_address_skips_a_clear_that_was_revoked() {
    let fx = fixture();
    let (id, _, first) = two_saved(&fx);
    let reason = fx.path.join("why");
    fs::write(&reason, "Reviewed patch").unwrap();
    for (number, historical) in [("1", true), ("2", false)] {
        review(&fx.path, "terra-1", &["start", &id, "--ps", number], 0);
        let address = format!("{id}/{number}");
        let mut args = vec![
            "post",
            "--head",
            address.as_str(),
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ];
        if historical {
            args.push("--historical");
        }
        review(&fx.path, "sol-9", &args, 0);
    }
    let before = change(&fx.path, &["show", &format!("{id}/reviewed")], 0);
    assert_eq!(
        before["data"]["change"]["current"],
        format!("{id}/2"),
        "{before}"
    );
    review(
        &fx.path,
        "sol-8",
        &[
            "post",
            "--head",
            &format!("{id}/2"),
            "--vote",
            "Code-Review=-1",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let vetoed = change(&fx.path, &["show", &format!("{id}/reviewed")], 0);
    assert_eq!(vetoed["data"]["change"]["head"], first, "{vetoed}");
    review(
        &fx.path,
        "sol-8",
        &[
            "post",
            "--head",
            &format!("{id}/2"),
            "--vote",
            "Code-Review=+1",
        ],
        0,
    );
    review(
        &fx.path,
        "sol-9",
        &[
            "post",
            "--head",
            &format!("{id}/2"),
            "--vote",
            "Code-Review=-1",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let after = change(&fx.path, &["show", &format!("{id}/reviewed")], 0);
    assert_eq!(after["data"]["change"]["head"], first, "{after}");
    assert_eq!(
        after["data"]["change"]["current"],
        format!("{id}/1"),
        "{after}"
    );
}

#[test]
fn patch_address_escapes_a_branch_collision_and_reads_landed_work() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let latest = git(&ws, &["rev-parse", "HEAD"]);
    let branch = format!("refs/heads/{id}/1");
    git(&fx.path, &["update-ref", &branch, &latest]);
    let selected = change(&fx.path, &["show", &format!("{id}/1")], 0);
    assert_eq!(selected["data"]["change"]["head"], first);
    let named = change(&fx.path, &["show", &branch], 0);
    assert_eq!(named["data"]["lookup"]["commit"], latest);
    let diff = super::change::stw(&fx.path, &["diff", &branch]);
    assert!(diff.status.success(), "{diff:?}");
    assert!(String::from_utf8(diff.stdout).unwrap().contains("two.txt"));

    git(&fx.path, &["checkout", "-q", "--detach"]);
    change(&fx.path, &["land", &id], 0);
    let landed = change(&fx.path, &["show", &format!("{id}/landed")], 0);
    assert_eq!(landed["data"]["change"]["head"], latest);
}

#[test]
fn patch_address_review_requires_a_saved_patch_and_a_matching_change() {
    let fx = fixture();
    let (id, _, _) = two_saved(&fx);
    let (other, _, _) = two_saved(&fx);
    let missing = change(&fx.path, &["show", &format!("{id}/reviewed")], 1);
    assert_eq!(missing["error"]["code"], "no-clear");
    for (selector, code, exit) in [("/1^", "usage", 2), ("/99", "not-a-version", 1)] {
        let failure = review(
            &fx.path,
            "sol-9",
            &[
                "post",
                "--head",
                &format!("{id}{selector}"),
                "--vote",
                "Code-Review=+1",
            ],
            exit,
        );
        assert_eq!(failure["code"], code, "{failure}");
    }
    let mismatch = review(
        &fx.path,
        "sol-9",
        &[
            "post",
            &other,
            "--head",
            &format!("{id}/1"),
            "--vote",
            "Code-Review=+1",
        ],
        2,
    );
    assert_eq!(mismatch["code"], "head-not-in-change", "{mismatch}");
}

#[test]
fn astra_unsaved_parent_uses_rebased_range() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let target = commit(&fx.path, "upstream", "new base\n", "feat: upstream");
    git(&ws, &["rebase", "-q", "--onto", &target, &base]);
    change(&ws, &["save", &id, "--base", &target], 0);
    let selected = format!("{id}/3~1");
    let parent = git(&ws, &["rev-parse", "HEAD~1"]);
    let shown = change(&fx.path, &["show", &selected], 0);
    let diff = super::change::stw(&fx.path, &["diff", &selected]);
    assert!(diff.status.success(), "{diff:?}");
    let patch = String::from_utf8(diff.stdout).unwrap();
    assert_eq!(shown["data"]["change"]["head"], parent);
    assert_eq!(
        shown["data"]["change"]["base"], target,
        "old={base}, patch={patch}"
    );
    assert!(
        patch.contains("one.txt") && !patch.contains("upstream"),
        "{patch}"
    );
    let branch = "refs/heads/unsaved-parent";
    git(&fx.path, &["update-ref", branch, &parent]);
    let branch_text = super::change::stw(&fx.path, &["diff", branch]);
    assert!(branch_text.status.success(), "{branch_text:?}");
    assert_eq!(String::from_utf8_lossy(&branch_text.stdout), patch);
    let branch_json = change(&fx.path, &["diff", branch], 0);
    assert_eq!(branch_json["head"], parent, "{branch_json}");
    assert_eq!(branch_json["from"], target, "{branch_json}");
    let newer = commit(
        &fx.path,
        "upstream-again",
        "next base\n",
        "feat: newer upstream",
    );
    git(&ws, &["rebase", "-q", "--onto", &newer, &target]);
    change(&ws, &["save", &id, "--base", &newer], 0);
    let newer_parent = git(&ws, &["rev-parse", "HEAD~1"]);
    let newer_branch = "refs/heads/another-unsaved-parent";
    git(&fx.path, &["update-ref", newer_branch, &newer_parent]);
    for (name, expected_head, expected_base) in [
        (branch, &parent, &target),
        (newer_branch, &newer_parent, &newer),
    ] {
        let doc = change(&fx.path, &["diff", name], 0);
        assert_eq!(doc["head"], *expected_head, "{doc}");
        assert_eq!(doc["from"], *expected_base, "{doc}");
        let text = super::change::stw(&fx.path, &["diff", name]);
        assert!(text.status.success(), "{text:?}");
        let body = String::from_utf8_lossy(&text.stdout);
        assert!(
            body.contains("one.txt") && !body.contains("upstream"),
            "{body}"
        );
    }
}

#[test]
fn astra_historical_branch_uses_original_range() {
    let fx = fixture();
    let (id, ws, first) = two_saved(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let target = commit(&fx.path, "upstream", "new base\n", "feat: upstream");
    git(&ws, &["rebase", "-q", "--onto", &target, &base]);
    change(&ws, &["save", &id, "--base", &target], 0);
    let branch = format!("refs/heads/{id}/1");
    git(&fx.path, &["update-ref", &branch, &first]);
    let diff = super::change::stw(&fx.path, &["diff", &branch]);
    assert!(diff.status.success(), "{diff:?}");
    let patch = String::from_utf8(diff.stdout).unwrap();
    assert!(
        patch.contains("one.txt") && !patch.contains("upstream"),
        "{patch}"
    );
}

#[test]
fn astra_historical_read_keeps_actual_clean_state() {
    let fx = fixture();
    let (id, _, _) = two_saved(&fx);
    let actual = change(&fx.path, &["show", &id], 0);
    assert!(actual["data"]["change"]["unsaved"].is_null());
    let selected = format!("{id}/1");
    let older = change(&fx.path, &["show", &selected], 0);
    let text = super::change::stw(&fx.path, &["show", &selected]);
    let body = String::from_utf8(text.stdout).unwrap();
    assert!(
        older["data"]["change"]["unsaved"].is_null(),
        "json={} text={body}",
        older["data"]["change"]["unsaved"]
    );
    assert!(!body.contains("unsaved_head"), "{body}");
}

#[test]
fn reviewer_saved_parent_uses_consistent_merge_base() {
    let fx = fixture();
    let (id, ws, _) = two_saved(&fx);
    let saved = git(&ws, &["rev-parse", "HEAD"]);
    let upstream = commit(&fx.path, "upstream", "foreign upstream\n", "Upstream");
    git(
        &ws,
        &["merge", "--no-ff", "-m", "merge upstream", &upstream],
    );
    change(&ws, &["save", &id, "--base", &upstream], 0);
    let raw = format!("{id}/3^");
    let shown = change(&fx.path, &["show", &raw], 0);
    let text = super::change::stw(&fx.path, &["show", &raw]);
    let body = String::from_utf8(text.stdout).unwrap();
    let diff = super::change::stw(&fx.path, &["diff", &raw]);
    assert!(diff.status.success(), "{diff:?}");
    let patch = String::from_utf8(diff.stdout).unwrap();
    assert_eq!(shown["data"]["change"]["head"], saved, "{shown}");
    let json_base = shown["data"]["change"]["base"].as_str().unwrap();
    assert!(
        body.lines()
            .any(|line| line.trim_start().starts_with("base ") && line.ends_with(json_base)),
        "json base={json_base}, text={body}, patch={patch}"
    );
    assert_eq!(patch.contains("upstream"), json_base == upstream);
}

#[test]
fn reviewer_carry_destination_is_sha_only_or_refuses_shared_destination() {
    for shared in [false, true] {
        let fx = fixture();
        let (id, worktree) = start(&fx.path);
        let old = commit(
            &worktree,
            "one",
            "one\n",
            &format!("Original message\n\nStw-Id: {id}"),
        );
        change(&worktree, &["save", &id], 0);
        review(&fx.path, "terra", &["start", &id], 0);
        let reason = fx.path.join("reason.txt");
        fs::write(&reason, "Reviewed exact changes.").unwrap();
        review(
            &fx.path,
            "reviewer",
            &[
                "post",
                "--head",
                &old,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason.to_str().unwrap(),
            ],
            0,
        );
        let amended = format!("Improved message\n\nStw-Id: {id}");
        git(&worktree, &["commit", "--amend", "-m", &amended]);
        change(&worktree, &["save", &id], 0);
        let new = git(&worktree, &["rev-parse", "HEAD"]);
        let target = format!("{id}/2");
        if shared {
            let (other, second) = start(&fx.path);
            git(&second, &["checkout", "--detach", &new]);
            change(&second, &["save", &other], 0);
        }
        let before = git(&fx.path, &["show-ref"]);
        if shared {
            let by_sha = review(
                &fx.path,
                "sol",
                &["carry", "--msg-only", "--from", &old, "--to", &new],
                1,
            );
            assert_eq!(by_sha["code"], "ambiguous-change", "{by_sha}");
            let addressed = review(
                &fx.path,
                "sol",
                &["carry", "--msg-only", "--from", &old, "--to", &target],
                2,
            );
            assert_eq!(addressed["code"], "usage", "{addressed}");
            assert_eq!(git(&fx.path, &["show-ref"]), before);
        } else {
            let addressed = review(
                &fx.path,
                "sol",
                &["carry", "--msg-only", "--from", &old, "--to", &target],
                2,
            );
            assert_eq!(addressed["code"], "usage", "{addressed}");
            let by_sha = review(
                &fx.path,
                "sol",
                &["carry", "--msg-only", "--from", &old, "--to", &new],
                0,
            );
            assert_eq!(by_sha["head"], new, "{by_sha}");
        }
    }
}
