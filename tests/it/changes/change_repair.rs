//! `stw change repair`: the stored edges are judged again with the rules of `save` today, and the warning
//! of `save` that the previous head stays a second work head.
use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

use super::change::{fixture, git, json, record, reference, start, state, stw};
use super::change_save_base::{conflicting, own, rebase_with_conflict};

/// Writes the record as `save` of an older build left it: every edge of work says `supersedes: false`.
/// A record is a blob behind `refs/stw/changes/<id>/meta`; the test writes the blob and moves the ref.
fn as_the_old_save_left_it(fx: &crate::common::Fx, id: &str) {
    let mut doc = record(fx, id);
    for fact in doc["facts"].as_array_mut().unwrap() {
        if fact["k"] == "edge" && fact["origin"] == "work" {
            fact["supersedes"] = Value::Bool(false);
        }
    }
    let mut child = Command::new("git")
        .current_dir(&fx.path)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut body = serde_json::to_vec_pretty(&doc).unwrap();
    body.push(b'\n');
    child.stdin.take().unwrap().write_all(&body).unwrap();
    let out = child.wait_with_output().unwrap();
    let blob = String::from_utf8(out.stdout).unwrap().trim().to_string();
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
}

fn edge_flags(fx: &crate::common::Fx, id: &str) -> Vec<Value> {
    record(fx, id)["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["k"] == "edge")
        .map(|f| f["supersedes"].clone())
        .collect()
}

/// The rewrite of the real case: a rebase with conflicts, one more commit, saved with `--base`.
fn rebased_and_saved() -> (crate::common::Fx, String, std::path::PathBuf) {
    let (fx, id, ws, onto) = conflicting();
    rebase_with_conflict(&ws, &onto, "merged\n");
    own(&ws, "later", "later\n", "a commit after the rebase");
    json(&fx.path, &["save", &id, "--base", &onto], 0);
    (fx, id, ws)
}

/// A second tip that no rewrite explains: a commit, a checkout of the base, another commit.
fn second_tip() -> (crate::common::Fx, String, std::path::PathBuf) {
    let (fx, id, ws, _onto) = conflicting();
    git(&ws, &["checkout", "-q", "--detach", "HEAD^"]);
    own(&ws, "other", "other\n", "another work");
    (fx, id, ws)
}

#[test]
fn repair_marks_the_edge_of_a_rewrite_that_save_did_not_recognise() {
    let (fx, id, _ws) = rebased_and_saved();
    as_the_old_save_left_it(&fx, &id);
    assert!(edge_flags(&fx, &id).contains(&Value::Bool(false)));
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");

    let before = reference(&fx, &id, "meta");
    let plan = json(&fx.path, &["repair", &id, "--dry-run"], 0);
    assert_eq!(plan["outcome"], "planned", "{plan}");
    assert_eq!(plan["edges"][0]["supersedes_before"], false, "{plan}");
    assert_eq!(plan["edges"][0]["supersedes_after"], true, "{plan}");
    assert!(plan["edges"][0]["evidence"].is_string(), "{plan}");
    assert_eq!(plan["work_heads_before"].as_array().unwrap().len(), 2);
    assert_eq!(plan["work_heads_after"].as_array().unwrap().len(), 1);
    assert_eq!(
        reference(&fx, &id, "meta"),
        before,
        "a dry run writes nothing"
    );

    let done = json(&fx.path, &["repair", &id], 0);
    assert_eq!(done["outcome"], "done", "{done}");
    assert_eq!(done["writes"][0], "local-ref", "{done}");
    assert_ne!(reference(&fx, &id, "meta"), before);
    assert!(edge_flags(&fx, &id).iter().all(|f| f == true));
    let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{landed}");
}

#[test]
fn repair_adds_no_head_no_fact_and_no_commit() {
    let (fx, id, _ws) = rebased_and_saved();
    as_the_old_save_left_it(&fx, &id);
    let before = record(&fx, &id);
    let refs = git(&fx.path, &["for-each-ref"]);
    json(&fx.path, &["repair", &id], 0);
    let after = record(&fx, &id);
    assert_eq!(
        before["facts"].as_array().unwrap().len(),
        after["facts"].as_array().unwrap().len()
    );
    let strip = |doc: &Value| {
        let mut doc = doc.clone();
        for fact in doc["facts"].as_array_mut().unwrap() {
            let fact = fact.as_object_mut().unwrap();
            fact.remove("supersedes");
            fact.remove("repaired");
        }
        doc
    };
    assert_eq!(strip(&before), strip(&after));
    let changed: Vec<String> = git(&fx.path, &["for-each-ref"])
        .lines()
        .filter(|l| !refs.contains(l))
        .map(str::to_string)
        .collect();
    assert_eq!(changed.len(), 1, "{changed:?}");
    assert!(
        changed[0].ends_with(&format!("refs/stw/changes/{id}/meta")),
        "{changed:?}"
    );
}

#[test]
fn repair_of_a_healthy_record_says_no_edge_changes_and_writes_nothing() {
    let (fx, id, _ws) = rebased_and_saved();
    let before = state(&fx);
    let doc = json(&fx.path, &["repair", &id], 0);
    assert_eq!(doc["outcome"], "unchanged", "{doc}");
    assert_eq!(doc["edges"].as_array().unwrap().len(), 0);
    let out = stw(&fx.path, &["repair", &id]);
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout)
        .unwrap()
        .contains("no edge changes"));
    assert_eq!(state(&fx), before);
}

#[test]
fn repair_never_heals_a_real_second_tip() {
    let (fx, id, _ws) = second_tip();
    json(&fx.path, &["save", &id], 0);
    assert_eq!(edge_flags(&fx, &id).last(), Some(&Value::Bool(false)));
    let before = state(&fx);
    let doc = json(&fx.path, &["repair", &id], 0);
    assert_eq!(doc["outcome"], "unchanged", "{doc}");
    assert_eq!(state(&fx), before);
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 1);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");
}

#[test]
fn repair_never_turns_a_replacement_into_none() {
    let (fx, id, ws) = rebased_and_saved();
    let flags = edge_flags(&fx, &id);
    assert!(flags.iter().all(|f| f == true), "{flags:?}");
    // another real second tip after the repaired edge: its false stays false, the true ones stay true
    git(&ws, &["checkout", "-q", "--detach", "HEAD~2"]);
    own(&ws, "other", "other\n", "another work");
    json(&fx.path, &["save", &id], 0);
    let before = edge_flags(&fx, &id);
    json(&fx.path, &["repair", &id], 0);
    assert_eq!(edge_flags(&fx, &id), before);
}

#[test]
fn repair_heals_exactly_the_edge_that_the_reflog_walk_affirms() {
    let (fx, id, ws) = rebased_and_saved();
    // a second edge that no reflog entry explains: a commit on the base, not on the rewritten head
    git(&ws, &["checkout", "-q", "--detach", "HEAD~2"]);
    own(&ws, "other", "other\n", "another work");
    json(&fx.path, &["save", &id], 0);
    as_the_old_save_left_it(&fx, &id);
    let flags = edge_flags(&fx, &id);
    assert!(flags.iter().all(|f| f == false), "{flags:?}");
    let doc = json(&fx.path, &["repair", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(doc["edges"].as_array().unwrap().len(), 2, "{doc}");
    assert_eq!(
        doc["edges"][1]["evidence"], "folds and rebases in the reflog",
        "{doc}"
    );
    let after = edge_flags(&fx, &id);
    assert_eq!(after.iter().filter(|f| *f == true).count(), 2, "{after:?}");
    assert_eq!(
        after.last(),
        Some(&Value::Bool(false)),
        "the second tip stays: {after:?}"
    );
}

#[test]
fn repair_twice_changes_nothing_the_second_time() {
    let (fx, id, _ws) = rebased_and_saved();
    as_the_old_save_left_it(&fx, &id);
    json(&fx.path, &["repair", &id], 0);
    let once = state(&fx);
    let meta = reference(&fx, &id, "meta");
    let again = json(&fx.path, &["repair", &id], 0);
    assert_eq!(again["outcome"], "unchanged", "{again}");
    assert_eq!(reference(&fx, &id, "meta"), meta);
    assert_eq!(state(&fx), once);
}

#[test]
fn repair_refuses_an_unknown_and_a_closed_change() {
    let fx = fixture();
    let doc = json(&fx.path, &["repair", "ZZZZ"], 1);
    assert_eq!(doc["error"]["code"], "not-found", "{doc}");
    let (id, _ws) = start(&fx.path);
    json(&fx.path, &["abandon", &id], 0);
    let doc = json(&fx.path, &["repair", &id], 1);
    assert_eq!(doc["error"]["code"], "change-closed", "{doc}");
    assert_eq!(
        doc["error"]["next"],
        format!("stw change reopen {id}"),
        "{doc}"
    );
}

#[test]
fn repair_of_a_change_that_another_command_holds_is_busy() {
    let (fx, id, _ws) = rebased_and_saved();
    as_the_old_save_left_it(&fx, &id);
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(fx.path.join(format!(".git/stw/changes/{id}.flock")))
        .unwrap();
    lock.lock().unwrap();
    let before = state(&fx);
    let doc = json(&fx.path, &["repair", &id], 1);
    assert_eq!(doc["error"]["code"], "change-busy", "{doc}");
    assert_eq!(state(&fx), before);
    lock.unlock().unwrap();
    assert_eq!(json(&fx.path, &["repair", &id], 0)["outcome"], "done");
}

#[test]
fn save_warns_when_the_previous_head_stays_a_second_work_head() {
    let (fx, id, _ws) = second_tip();
    let doc = json(&fx.path, &["save", &id], 0);
    let old = doc["previous_head"].as_str().unwrap().to_string();
    let warning = &doc["warnings"][0];
    assert_eq!(warning["code"], "previous-head-not-replaced", "{doc}");
    assert_eq!(warning["previous_head"], old.as_str(), "{doc}");
    assert!(warning["message"]
        .as_str()
        .unwrap()
        .contains(&format!("stw change repair {id}")));
    assert_eq!(doc["outcome"], "done", "the save itself is not refused");
}

#[test]
fn save_warns_in_the_text_and_on_a_dry_run() {
    let (fx, id, _ws) = second_tip();
    let out = stw(&fx.path, &["save", &id, "--dry-run"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("warning: this save does not replace the previous head"),
        "{text}"
    );
    assert!(
        text.contains("land will refuse (several work heads)"),
        "{text}"
    );
    assert!(text.contains(&format!("stw change repair {id}")), "{text}");
}

#[test]
fn save_does_not_warn_in_the_normal_case() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, "x", "x\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["warnings"].as_array().unwrap().len(), 0, "{doc}");
    own(&ws, "y", "y\n", "two");
    let out = stw(&fx.path, &["save", &id]);
    assert!(!String::from_utf8(out.stdout).unwrap().contains("warning:"));
}

#[test]
fn save_does_not_warn_after_a_rebase_with_conflicts_and_a_commit() {
    let (fx, id, ws, onto) = conflicting();
    rebase_with_conflict(&ws, &onto, "merged\n");
    own(&ws, "later", "later\n", "a commit after the rebase");
    let doc = json(&fx.path, &["save", &id, "--base", &onto], 0);
    assert_eq!(doc["warnings"].as_array().unwrap().len(), 0, "{doc}");
}

/// Rule of the warning: it comes only when the previous head and the new head are both work heads. A head
/// that only moved HEAD (checkout, no commit made here) is no work head, so the previous head stays the
/// only one and `land` has nothing to refuse.
#[test]
fn save_does_not_warn_when_head_only_moved() {
    let (fx, id, ws, _onto) = conflicting();
    git(&ws, &["checkout", "-q", "--detach", "HEAD^"]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["warnings"].as_array().unwrap().len(), 0, "{doc}");
}

/// The second-head warning stands in the same `warnings` array as the stale-base warning of `save`
/// (tests/it/changes/change_base_warning.rs), as one entry with a `code`. Both together are not reachable: the stale
/// base needs a clear chain of own commits, a second tip has none. When both come, the stale base is first.
#[test]
fn the_second_head_warning_is_one_entry_of_the_warnings_array() {
    let (fx, id, ws, onto) = conflicting();
    git(&ws, &["checkout", "-q", "--detach", &onto]);
    own(&ws, "other", "other\n", "another work");
    let doc = json(&fx.path, &["save", &id], 0);
    let warnings = doc["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{doc}");
    assert_eq!(warnings[0]["code"], "previous-head-not-replaced", "{doc}");
}
