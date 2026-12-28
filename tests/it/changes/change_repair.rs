//! `stw change repair`: the stored edges are judged again with the rules of `save` today, and the warning
//! of `save` that the previous head stays a second work head.
use std::io::Write;
use std::process::{Command, Stdio};

use serde_json::Value;

use super::change::{commit, fixture, git, json, record, reference, start, state, stw};
use super::change_save_base::{conflicting, own, rebase_with_conflict};

/// Writes the record as `save` of an older build left it: every edge of work says `supersedes: false`.
/// A record is a blob behind `refs/stw/changes/<id>/meta`; the test writes the blob and moves the ref.
pub(super) fn as_the_old_save_left_it(fx: &crate::common::Fx, id: &str) {
    let mut doc = record(fx, id);
    for fact in doc["facts"].as_array_mut().unwrap() {
        if fact["k"] == "edge" && fact["origin"] == "work" {
            fact["supersedes"] = Value::Bool(false);
        }
    }
    write_record(fx, id, &doc);
}

fn write_record(fx: &crate::common::Fx, id: &str, doc: &Value) {
    let mut child = Command::new("git")
        .current_dir(&fx.path)
        .args(["hash-object", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut body = serde_json::to_vec_pretty(doc).unwrap();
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
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["edges"][0]["supersedes_before"], false,
        "{plan}"
    );
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["edges"][0]["supersedes_after"], true,
        "{plan}"
    );
    assert!(
        plan["data"]["items"][0]["changes"][0]["edges"][0]["evidence"].is_string(),
        "{plan}"
    );
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["work_heads_before"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["work_heads_after"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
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
    assert_eq!(doc["outcome"], "ok", "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["edges"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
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
    assert_eq!(doc["outcome"], "ok", "{doc}");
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["edges"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["edges"][1]["evidence"],
        "folds and rebases in the reflog",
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
fn repair_classifies_each_rebase_using_its_recorded_base() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, "work", "work\n", "own work");
    json(&fx.path, &["save", &id], 0);
    for (name, content) in [("upstream-one", "one\n"), ("upstream-two", "two\n")] {
        let onto = commit(&fx.path, name, content, name);
        git(&ws, &["rebase", "-q", &onto]);
        json(&fx.path, &["save", &id], 0);
    }
    as_the_old_save_left_it(&fx, &id);
    let repaired = json(&fx.path, &["repair", &id], 0);
    let edges = repaired["data"]["items"][0]["changes"][0]["edges"]
        .as_array()
        .unwrap();
    let rebases: Vec<_> = edges
        .iter()
        .filter(|edge| edge["kind"] == "rebase")
        .collect();
    assert_eq!(rebases.len(), 2, "{repaired}");
    assert!(
        rebases
            .iter()
            .all(|edge| edge["evidence"] == "same patches"),
        "{repaired}"
    );
    assert!(edge_flags(&fx, &id).iter().all(|flag| flag == true));
}

#[test]
fn repair_twice_changes_nothing_the_second_time() {
    let (fx, id, _ws) = rebased_and_saved();
    as_the_old_save_left_it(&fx, &id);
    json(&fx.path, &["repair", &id], 0);
    let once = state(&fx);
    let meta = reference(&fx, &id, "meta");
    let again = json(&fx.path, &["repair", &id], 0);
    assert_eq!(again["outcome"], "ok", "{again}");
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
        doc["error"]["next"][0]["command"],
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
    let old = doc["data"]["items"][0]["changes"][0]["before"]
        .as_str()
        .unwrap()
        .to_string();
    let warning = &doc["data"]["items"][0]["changes"][0]["warnings"][0];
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["warnings"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{doc}"
    );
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["warnings"]
            .as_array()
            .unwrap()
            .len(),
        0,
        "{doc}"
    );
}

/// Rule of the warning: it comes only when the previous head and the new head are both work heads. A head
/// that only moved HEAD (checkout, no commit made here) is no work head, so the previous head stays the
/// only one and `land` has nothing to refuse.
#[test]
fn save_does_not_warn_when_head_only_moved() {
    let (fx, id, ws, _onto) = conflicting();
    git(&ws, &["checkout", "-q", "--detach", "HEAD^"]);
    let doc = json(&fx.path, &["save", &id], 0);
    // no second work head; the save only names what it leaves out
    let warnings = doc["data"]["items"][0]["changes"][0]["warnings"]
        .as_array()
        .unwrap();
    assert_eq!(warnings.len(), 1, "{doc}");
    assert_eq!(warnings[0]["code"], "commits-dropped", "{doc}");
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
    let warnings = doc["data"]["items"][0]["changes"][0]["warnings"]
        .as_array()
        .unwrap();
    // the save also leaves the earlier commit out, and says so after it
    assert_eq!(warnings.len(), 2, "{doc}");
    assert_eq!(warnings[0]["code"], "previous-head-not-replaced", "{doc}");
    assert_eq!(warnings[1]["code"], "commits-dropped", "{doc}");
}

fn tips(fx: &crate::common::Fx, id: &str) -> Vec<String> {
    json(&fx.path, &["repair", id, "--dry-run"], 0)["data"]["items"][0]["changes"][0]
        ["work_heads_after"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t.as_str().unwrap().to_string())
        .collect()
}

/// `second_tip`, saved: the saved head is "another work", the stray one is the first commit of the change.
fn stray() -> (
    crate::common::Fx,
    String,
    std::path::PathBuf,
    String,
    String,
) {
    let (fx, id, ws) = second_tip();
    json(&fx.path, &["save", &id], 0);
    let saved = reference(&fx, &id, "head");
    let other = tips(&fx, &id).into_iter().find(|t| *t != saved).unwrap();
    (fx, id, ws, saved, other)
}

#[test]
fn repair_discards_a_stray_work_head_after_a_dry_run_and_keeps_it_in_a_backup() {
    let (fx, id, _ws, saved, other) = stray();
    let before = state(&fx);
    let plan = json(
        &fx.path,
        &["repair", &id, "--discard-head", &other[..10], "--dry-run"],
        0,
    );
    assert_eq!(plan["outcome"], "planned", "{plan}");
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["discarded"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{plan}"
    );
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["discarded"][0]["commit"],
        other.as_str(),
        "{plan}"
    );
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["discarded"][0]["subject"], "own edit",
        "{plan}"
    );
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["after"],
        saved.as_str(),
        "{plan}"
    );
    assert_eq!(state(&fx), before, "a dry run writes nothing");

    let done = json(&_ws, &["repair", &id, "--discard-head", &other], 0);
    assert_eq!(done["outcome"], "done", "{done}");
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["discarded"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{done}"
    );
    let backup = done["data"]["items"][0]["changes"][0]["backup_ref"]
        .as_str()
        .unwrap();
    assert_eq!(git(&fx.path, &["rev-parse", backup]), other);
    assert_eq!(reference(&fx, &id, "head"), saved);
    assert_eq!(tips(&fx, &id), vec![saved.clone()]);
    let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{landed}");
    // the old head is still found through the change, and a later save adds nothing back
    let shown = json(&fx.path, &["show", &other], 0);
    assert_eq!(shown["data"]["change"]["id"], id.as_str(), "{shown}");
    json(&fx.path, &["save", &id], 0);
    assert_eq!(tips(&fx, &id), vec![saved]);
}

#[test]
fn repair_discards_the_saved_head_and_moves_the_worktree_to_the_other_one() {
    let (fx, id, ws, saved, other) = stray();
    std::fs::write(ws.join("other"), "edited\n").unwrap();
    let refused = json(&fx.path, &["repair", &id, "--discard-head", &saved], 1);
    assert_eq!(refused["error"]["code"], "uncommitted-work", "{refused}");
    git(&ws, &["checkout", "-q", "--", "other"]);

    let done = json(&fx.path, &["repair", &id, "--discard-head", &saved], 0);
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["after"],
        other.as_str(),
        "{done}"
    );
    assert_eq!(reference(&fx, &id, "head"), other);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), other);
    assert_eq!(tips(&fx, &id), vec![other.clone()]);
    // new work on the kept head saves and leaves one work head
    own(&ws, "more", "more\n", "more work");
    json(&fx.path, &["save", &id], 0);
    assert_eq!(tips(&fx, &id), vec![reference(&fx, &id, "head")]);
}

#[test]
fn only_the_owner_discards_and_only_a_work_head() {
    let (fx, id, _ws, _saved, other) = stray();
    let claim = |agent: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args(["claim", "--steal", &id, "--as", agent])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    let run = |agent: &str, head: &str, exit: i32| -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_AGENT", agent)
            .args(["change", "repair", &id, "--discard-head", head, "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    claim("alpha");
    let before = state(&fx);
    let refused = run("beta", &other, 1);
    assert_eq!(refused["error"]["code"], "claimed-by-other", "{refused}");
    let refused = run("alpha", "0000", 1);
    assert_eq!(refused["error"]["code"], "not-a-work-head", "{refused}");
    assert_eq!(state(&fx), before);
    assert_eq!(run("alpha", &other, 0)["outcome"], "done");
    let refused = run("alpha", &reference(&fx, &id, "head"), 1);
    assert_eq!(refused["error"]["code"], "one-work-head", "{refused}");
}

#[test]
fn discarding_names_only_the_commits_that_no_other_head_holds() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let tip = |file: &str| {
        own(&ws, file, "x\n", file);
        json(&fx.path, &["save", &id], 0);
        reference(&fx, &id, "head")
    };
    tip("shared");
    let first = tip("first");
    git(&ws, &["checkout", "-q", "--detach", "HEAD^"]);
    tip("second");
    let plan = json(
        &fx.path,
        &["repair", &id, "--discard-head", &first, "--dry-run"],
        0,
    );
    let gone: Vec<&Value> = plan["data"]["items"][0]["changes"][0]["discarded"]
        .as_array()
        .unwrap()
        .iter()
        .collect();
    assert_eq!(gone.len(), 1, "{plan}");
    assert_eq!(gone[0]["commit"], first.as_str(), "{plan}");
}

/// `stw ...` as the named agent; the JSON of a `change` or `review` command.
fn by(fx: &crate::common::Fx, agent: &str, args: &[&str], exit: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_AGENT", agent)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

/// Schema 5 lists historical patch sets in saved order. Repair can make an earlier one current.
fn reviewed_change(status: &Value) -> &Value {
    assert_eq!(status["schema_version"], 5, "{status}");
    let items = status["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{status}");
    &items[0]
}

fn current_patch_set(change: &Value) -> &Value {
    let current = change["patch_sets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|ps| ps["id"] == change["current"])
        .unwrap_or_else(|| panic!("no current patch set: {change}"));
    assert_eq!(current["discarded"], false, "{change}");
    assert_eq!(current["head"], change["head"], "{change}");
    current
}

fn clear(fx: &crate::common::Fx, id: &str, head: &str) {
    by(fx, "author-1", &["review", "start", id], 0);
    let reason = fx.path.parent().unwrap().join("reason.txt");
    std::fs::write(&reason, "checked the range\n").unwrap();
    by(
        fx,
        "rev-1",
        &[
            "review",
            "post",
            id,
            "--head",
            head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
}

/// Two work heads beside each other on a main line that did not move: (first, saved).
fn two_beside() -> (
    crate::common::Fx,
    String,
    std::path::PathBuf,
    String,
    String,
) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, "first", "1\n", "first work");
    json(&fx.path, &["save", &id], 0);
    let first = reference(&fx, &id, "head");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    own(&ws, "second", "2\n", "second work");
    json(&fx.path, &["save", &id], 0);
    let second = reference(&fx, &id, "head");
    (fx, id, ws, first, second)
}

pub(super) fn preds(fx: &crate::common::Fx, id: &str) -> String {
    git(
        &fx.path,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/stw/changes/{id}/pred/"),
        ],
    )
}

#[test]
fn discarding_the_head_leaves_an_ignored_moved_submodule_untouched() {
    let fx = fixture();
    let module = fx.path.join("sub");
    std::fs::create_dir(&module).unwrap();
    git(&module, &["init", "-q", "-b", "main"]);
    git(&module, &["commit", "--allow-empty", "-qm", "base"]);
    std::fs::write(
        fx.path.join(".gitmodules"),
        "[submodule \"sub\"]\npath = sub\nurl = ./sub\nignore = all\n",
    )
    .unwrap();
    git(&fx.path, &["add", ".gitmodules", "sub"]);
    git(&fx.path, &["commit", "-qm", "module"]);
    let (id, ws) = start(&fx.path);
    own(&ws, "first", "1\n", "first work");
    json(&fx.path, &["save", &id], 0);
    let first = reference(&fx, &id, "head");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    own(&ws, "second", "2\n", "second work");
    json(&fx.path, &["save", &id], 0);
    let second = reference(&fx, &id, "head");
    let sub = ws.join("sub");
    git(&ws, &["clone", "-q", module.to_str().unwrap(), "sub"]);
    git(&sub, &["commit", "--allow-empty", "-qm", "moved"]);
    let moved = git(&sub, &["rev-parse", "HEAD"]);
    json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&sub, &["rev-parse", "HEAD"]), moved);
}

#[test]
fn after_discarding_the_saved_head_the_change_is_reviewed_saved_published_and_landed() {
    let (fx, id, ws, first, second) = two_beside();
    // a CLEAR of the head that will be discarded must not count for the one that stays
    clear(&fx, &id, &second);
    assert!(!preds(&fx, &id).contains(&second));
    json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    assert!(
        preds(&fx, &id).contains(&second),
        "the discarded head is pinned"
    );

    let status = by(&fx, "author-1", &["review", "status", &id], 0);
    let change = reviewed_change(&status);
    assert_eq!(change["head"], first.as_str(), "{status}");
    let newest = current_patch_set(change);
    assert_eq!(newest["number"], 1, "{status}");
    assert_eq!(newest["head"], first.as_str(), "{status}");
    assert_ne!(newest["verdict"], "clear", "{status}");
    // the reviewed landing goes into the target of the Change
    let base = git(&fx.path, &["rev-parse", "main"]);
    git(&fx.path, &["switch", "-q", "--detach"]);
    let land = |head: &str, exit| {
        json(
            &fx.path,
            &[
                "land",
                &id,
                "--reviewed",
                "--into",
                "refs/heads/main",
                "--expect-head",
                head,
                "--expect-target",
                &base,
            ],
            exit,
        )
    };
    let refused = land(&first, 1);
    assert_eq!(refused["outcome"], "refused", "{refused}");

    // review start and post on the head that stayed, then a further save, review and both ways out
    clear(&fx, &id, &first);
    own(&ws, "more", "3\n", "more work");
    json(&fx.path, &["save", &id], 0);
    let head = reference(&fx, &id, "head");
    clear(&fx, &id, &head);
    let bare = fx.path.parent().unwrap().join("remote.git");
    git(&fx.path, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    fx.set_origin_url(bare.to_str().unwrap());
    json(&fx.path, &["publish", &id, "--branch", "work"], 0);
    assert_eq!(git(&bare, &["rev-parse", "work"]), head);
    let landed = land(&head, 0);
    assert_eq!(landed["outcome"], "done", "{landed}");
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), head);
}

#[test]
fn moving_to_the_other_head_never_writes_over_an_ignored_file() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, "ig", "tracked\n", "tracks ig");
    json(&fx.path, &["save", &id], 0);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    own(&ws, "other", "2\n", "other work");
    json(&fx.path, &["save", &id], 0);
    let second = reference(&fx, &id, "head");
    std::fs::write(fx.path.join(".git/info/exclude"), "ig\n.worktrees/\n").unwrap();
    std::fs::write(ws.join("ig"), "precious\n").unwrap();
    let before = state(&fx);
    for extra in [&["--dry-run"][..], &[]] {
        let mut args = vec!["repair", &id, "--discard-head", &second];
        args.extend_from_slice(extra);
        let refused = json(&fx.path, &args, 1);
        assert_eq!(refused["error"]["code"], "ignored-in-the-way", "{refused}");
    }
    assert_eq!(
        std::fs::read_to_string(ws.join("ig")).unwrap(),
        "precious\n"
    );
    assert_eq!(state(&fx), before);
}

#[test]
fn a_discard_waits_for_a_save_and_for_an_open_operation() {
    let (fx, id, ws, first, second) = two_beside();
    let admin = git(&ws, &["rev-parse", "--absolute-git-dir"]);
    let marker = std::path::Path::new(&admin).join("MERGE_HEAD");
    std::fs::write(&marker, format!("{first}\n")).unwrap();
    let refused = json(&fx.path, &["repair", &id, "--discard-head", &second], 1);
    assert_eq!(
        refused["error"]["code"], "operation-in-progress",
        "{refused}"
    );
    std::fs::remove_file(marker).unwrap();
    own(&ws, "unsaved", "u\n", "not saved");
    let refused = json(&fx.path, &["repair", &id, "--discard-head", &first], 1);
    assert_eq!(refused["error"]["code"], "unsaved", "{refused}");
}

#[test]
fn discarding_a_head_takes_the_heads_below_it_along() {
    let (fx, id, ws, first, second) = two_beside();
    // a third edit on top of the first one: `first` is below it and no head of its own
    git(&ws, &["checkout", "-q", "--detach", &first]);
    own(&ws, "third", "3\n", "on top of first");
    json(&fx.path, &["save", &id], 0);
    let third = reference(&fx, &id, "head");
    json(&fx.path, &["repair", &id, "--discard-head", &third], 0);
    assert_eq!(tips(&fx, &id), vec![second]);
}

/// Check the saved order, including discarded numbers, then select the current patch set.
fn newest_patch_set(fx: &crate::common::Fx, id: &str) -> Value {
    let status = by(fx, "author-1", &["review", "status", id], 0);
    let versions = reviewed_change(&status)["patch_sets"].as_array().unwrap();
    let numbers: Vec<_> = versions
        .iter()
        .map(|version| version["number"].as_u64().unwrap())
        .collect();
    assert_eq!(
        numbers,
        if versions.len() == 2 {
            vec![1, 2]
        } else {
            vec![1, 2, 3]
        },
        "{status}"
    );
    current_patch_set(reviewed_change(&status)).clone()
}

#[test]
fn discarding_across_two_bases_leaves_the_base_of_the_head_that_stayed() {
    // `named`: the discarded head was saved with `--base` on the newer main, so the record names a base above the kept one
    for (stays_on_newer, named) in [(false, false), (true, false), (false, true)] {
        let fx = fixture();
        let (id, ws) = start(&fx.path);
        let old = git(&fx.path, &["rev-parse", "main"]);
        std::fs::write(fx.path.join("main-on"), "m\n").unwrap();
        git(&fx.path, &["add", "main-on"]);
        git(&fx.path, &["commit", "-qm", "main goes on"]);
        let newer = git(&fx.path, &["rev-parse", "main"]);
        let (stays, goes) = if stays_on_newer {
            (&newer, &old)
        } else {
            (&old, &newer)
        };
        git(&ws, &["checkout", "-q", "--detach", stays]);
        own(&ws, "first", "1\n", "first work");
        json(&fx.path, &["save", &id], 0);
        let first = reference(&fx, &id, "head");
        git(&ws, &["checkout", "-q", "--detach", goes]);
        own(&ws, "second", "2\n", "second work");
        if named {
            json(&fx.path, &["save", &id, "--base", &newer], 0);
        } else {
            json(&fx.path, &["save", &id], 0);
        }
        let second = reference(&fx, &id, "head");

        let number = record(&fx, &id)["facts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["k"] == "edge" || f["k"] == "kept")
            .count();
        json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
        let pin = format!("refs/stw/changes/{id}/pred/{number}");
        assert_eq!(git(&fx.path, &["rev-parse", &pin]), second);
        let shown = json(&fx.path, &["show", &id], 0);
        assert_eq!(shown["data"]["change"]["base"], stays.as_str(), "{shown}");
        let newest = newest_patch_set(&fx, &id);
        assert_eq!(newest["head"], first.as_str(), "{newest}");
        assert_eq!(newest["base"]["state"], "ok", "{newest}");
        assert_eq!(newest["base"]["value"], stays.as_str(), "{newest}");

        if !stays_on_newer && !named {
            // a record without the base fact (the discard writes none when the kept line holds a merge):
            // the later patch sets still go on from the base of the head that stayed
            let mut doc = record(&fx, &id);
            doc["facts"]
                .as_array_mut()
                .unwrap()
                .retain(|f| f["why"] != "discard");
            write_record(&fx, &id, &doc);
            own(&ws, "more", "3\n", "more work");
            json(&fx.path, &["save", &id], 0);
        } else {
            // the predecessor of a rewrite right after the discard takes a number of its own
            git(
                &ws,
                &["commit", "-q", "--amend", "-m", "first work, reworded"],
            );
            json(&fx.path, &["save", &id], 0);
            assert!(preds(&fx, &id).contains(&second), "still pinned");
        }
        let newest = newest_patch_set(&fx, &id);
        assert_eq!(newest["base"]["state"], "ok", "{newest}");
        assert_eq!(newest["base"]["value"], stays.as_str(), "{newest}");
    }
}

#[test]
fn a_discard_keeps_the_base_when_moving_it_would_drop_work() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let old = git(&fx.path, &["rev-parse", "main"]);
    // a commit without a `Stw-Id` on a branch that is not `main`: it can be work of the change
    git(&fx.path, &["checkout", "-q", "-b", "beside"]);
    std::fs::write(fx.path.join("beside"), "b\n").unwrap();
    git(&fx.path, &["add", "beside"]);
    git(&fx.path, &["commit", "-qm", "on a branch"]);
    git(&fx.path, &["checkout", "-q", "main"]);
    git(&ws, &["checkout", "-q", "--detach", "beside"]);
    own(&ws, "first", "1\n", "first work");
    json(&fx.path, &["save", &id], 0);
    git(&ws, &["checkout", "-q", "--detach", &old]);
    own(&ws, "second", "2\n", "second work");
    json(&fx.path, &["save", &id], 0);
    let second = reference(&fx, &id, "head");
    let beside = git(&fx.path, &["rev-parse", "beside"]);
    let done = json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["warnings"][0]["suggested_base"],
        beside.as_str(),
        "{done}"
    );
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["base"], old.as_str(), "{shown}");
}

#[test]
fn a_record_that_cannot_be_written_after_the_move_names_the_way_back() {
    let (fx, id, ws, _first, second) = two_beside();
    let lock = fx
        .path
        .join(format!(".git/refs/stw/changes/{id}/meta.lock"));
    std::fs::write(&lock, "").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["change", "repair", &id, "--discard-head", &second, "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let failed: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    let message = failed["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&format!("`git reset --keep {second}`")),
        "{failed}"
    );
    std::fs::remove_file(lock).unwrap();
    git(&ws, &["reset", "-q", "--keep", &second]);
    json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
}

#[test]
fn a_discard_that_keeps_an_older_base_names_the_base() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, "first", "1\n", "first work");
    json(&fx.path, &["save", &id], 0);
    let first = reference(&fx, &id, "head");
    let old = git(&fx.path, &["rev-parse", "main"]);
    // the other head stands on a branch that is not `main`: its commit there can be work of the change
    git(&fx.path, &["checkout", "-q", "-b", "side"]);
    std::fs::write(fx.path.join("side"), "s\n").unwrap();
    git(&fx.path, &["add", "side"]);
    git(&fx.path, &["commit", "-qm", "on a side branch"]);
    let side = git(&fx.path, &["rev-parse", "side"]);
    git(&fx.path, &["checkout", "-q", "main"]);
    git(&ws, &["checkout", "-q", "--detach", &side]);
    own(&ws, "second", "2\n", "second work");
    json(&fx.path, &["save", &id], 0);

    for args in [
        &["repair", &id, "--discard-head", &first, "--dry-run"][..],
        &["repair", &id, "--discard-head", &first],
    ] {
        let done = json(&fx.path, args, 0);
        let warning = &done["data"]["items"][0]["changes"][0]["warnings"][0];
        assert_eq!(warning["code"], "base-older-than-first-parent", "{done}");
        assert_eq!(warning["suggested_base"], side.as_str(), "{done}");
        let command = format!("stw change save {id} --base {side}");
        let message = warning["message"].as_str().unwrap();
        assert!(message.contains(&command), "{done}");
    }
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["base"], old.as_str(), "{shown}");
}

#[test]
fn review_outdated_for_two_work_heads_names_the_discard() {
    let (fx, id, _ws, first, second) = two_beside();
    let base = git(&fx.path, &["rev-parse", "main"]);
    let refused = json(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            "refs/heads/main",
            "--expect-head",
            &second,
            "--expect-target",
            &base,
        ],
        1,
    );
    assert_eq!(refused["error"]["code"], "review-outdated", "{refused}");
    assert_eq!(refused["error"]["next"].as_array().unwrap().len(), 1);
    assert_eq!(
        refused["error"]["next"][0]["command"],
        format!("stw change repair {id} --discard-head {first} --dry-run"),
        "{refused}"
    );
}

#[test]
fn show_marks_the_discarded_head() {
    let (fx, id, _ws, _first, second) = two_beside();
    json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    let discarded: Vec<_> = shown["data"]["change"]["patch_sets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|ps| ps["discarded"] == true)
        .map(|ps| ps["head"].as_str().unwrap())
        .collect();
    assert_eq!(discarded, [second.as_str()], "{shown}");
    let text = String::from_utf8(stw(&fx.path, &["show", &id]).stdout).unwrap();
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with("predecessors"))
        .unwrap_or_else(|| panic!("{text}"));
    let mark = format!("{} (discarded)", &second[..12]);
    assert!(line.contains(&mark), "{text}");
}

#[test]
fn review_check_is_not_clear_while_a_second_work_head_stays() {
    let (fx, id, _ws, _first, second) = two_beside();
    clear(&fx, &id, &second);
    let refused = by(&fx, "author-1", &["review", "check", &id], 1);
    assert_eq!(refused["code"], "several-work-heads", "{refused}");
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("2 work heads"), "{refused}");
    assert!(
        message.contains(&format!("stw change repair {id}")),
        "{refused}"
    );
}

#[test]
fn repair_recovers_the_discarded_commit_without_the_backup_ref() {
    let (fx, id, ws, saved, other) = stray();
    let output = stw(&ws, &["repair", &id, "--discard-head", &other[..10]]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(output.status.success(), "{text}");
    let backup = text
        .lines()
        .find_map(|line| line.strip_prefix("backup: "))
        .unwrap();
    git(&fx.path, &["update-ref", "-d", backup, &other]);
    let command = text
        .lines()
        .find_map(|line| line.strip_prefix("way back: in the worktree: git "))
        .unwrap();
    let (pick, save) = command.split_once(" && stw change ").unwrap();
    git(&ws, &pick.split_whitespace().collect::<Vec<_>>());
    assert!(stw(&ws, &save.split_whitespace().collect::<Vec<_>>())
        .status
        .success());
    assert_eq!(git(&ws, &["rev-parse", "HEAD^"]), saved);
    assert_eq!(
        git(&ws, &["rev-parse", "HEAD:a"]),
        git(&ws, &["rev-parse", &format!("{other}:a")])
    );
    assert_eq!(
        reference(&fx, &id, "head"),
        git(&ws, &["rev-parse", "HEAD"])
    );
    assert!(pick.ends_with(&other), "{pick}");
}

#[test]
fn legacy_numbers_are_frozen_before_discarding_two_more_heads() {
    let (fx, id, ws, first, second) = two_beside();
    let mut doc = record(&fx, &id);
    for edge in doc["facts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .filter(|fact| fact["k"] == "edge")
    {
        for key in ["number", "base", "predecessor", "command", "operation"] {
            edge.as_object_mut().unwrap().remove(key);
        }
    }
    write_record(&fx, &id, &doc);
    json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    for number in [3, 4] {
        git(&ws, &["checkout", "-q", "--detach", "main"]);
        own(&ws, "next", &format!("{number}\n"), "next work");
        json(&fx.path, &["save", &id], 0);
        let head = reference(&fx, &id, "head");
        let doc = record(&fx, &id);
        let edge = doc["facts"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|f| f["k"] == "edge")
            .unwrap();
        assert_eq!(edge["number"], number);
        assert_eq!(edge["command"], "save");
        assert_eq!(edge["predecessor"], format!("{id}/1"));
        assert_eq!(edge["base"], git(&fx.path, &["rev-parse", "main"]));
        assert!(edge["operation"].as_str().is_some_and(|id| !id.is_empty()));
        if number == 3 {
            let frozen = doc["facts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["k"] == "discarded")
                .unwrap();
            assert_eq!(frozen["legacy_numbers"][&first], 1);
            assert_eq!(frozen["legacy_numbers"][&second], 2);
        }
        json(&fx.path, &["repair", &id, "--discard-head", &head], 0);
        let status = by(&fx, "author-1", &["review", "status", &id], 0);
        let current = current_patch_set(reviewed_change(&status));
        assert_eq!(current["number"], 1, "{status}");
    }
}

#[test]
fn an_older_writer_continues_from_the_highest_number() {
    let (fx, id, ws, _, _) = two_beside();
    let mut doc = record(&fx, &id);
    let last = doc["facts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .rev()
        .find(|f| f["k"] == "edge")
        .unwrap();
    for key in ["number", "base", "predecessor", "command", "operation"] {
        last.as_object_mut().unwrap().remove(key);
    }
    write_record(&fx, &id, &doc);
    let status = by(&fx, "author-1", &["review", "status", &id], 0);
    assert_eq!(reviewed_change(&status)["patch_sets"][1]["number"], 2);
    own(&ws, "third", "3\n", "third work");
    let saved = stw(&fx.path, &["save", &id]);
    assert!(saved.status.success());
    let doc = record(&fx, &id);
    let edge = doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|f| f["k"] == "edge")
        .unwrap();
    assert_eq!(edge["number"], 3);
    let status = by(&fx, "author-1", &["review", "status", &id], 0);
    assert_eq!(reviewed_change(&status)["patch_sets"][1]["number"], 2);
    let output = String::from_utf8(saved.stdout).unwrap();
    assert!(
        output.contains(&format!("stw undo {}", edge["operation"].as_str().unwrap())),
        "{output}"
    );
}

#[test]
fn the_review_of_the_kept_head_survives_a_discard_of_an_entire_line() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    own(&ws, "one", "1\n", "first");
    json(&fx.path, &["save", &id], 0);
    let first = reference(&fx, &id, "head");
    clear(&fx, &id, &first);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    for name in ["second", "third"] {
        own(&ws, name, name, name);
        json(&fx.path, &["save", &id], 0);
    }
    let head = reference(&fx, &id, "head");
    json(&fx.path, &["repair", &id, "--discard-head", &head], 0);
    let status = by(&fx, "author-1", &["review", "status", &id], 0);
    let current = current_patch_set(reviewed_change(&status));
    assert_eq!(current["number"], 1, "{status}");
    assert_eq!(current["verdict"], "clear", "{status}");
}

#[test]
fn discard_review_lists_the_discussion_and_reserves_the_number() {
    let (fx, id, ws, first, second) = two_beside();
    clear(&fx, &id, &second);
    json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    let status = by(&fx, "author-1", &["review", "status", &id], 0);
    let change = reviewed_change(&status);
    let versions = change["patch_sets"].as_array().unwrap();
    assert_eq!(versions.len(), 2, "{status}");
    assert_eq!(versions[0]["head"], first, "{status}");
    assert_eq!(versions[0]["number"], 1);
    assert_eq!(versions[1]["head"], second, "{status}");
    assert_eq!(versions[1]["discarded"], true);
    let votes = versions[1]["votes"].as_array().unwrap();
    assert_eq!(votes.len(), 1, "{status}");
    assert_eq!(votes[0]["label"], "Code-Review");
    assert_eq!(votes[0]["value"], 2);
    assert_eq!(versions[1]["request"]["by"], "author-1", "{status}");
    assert_eq!(versions[1]["request"]["state"], "open");
    let current = current_patch_set(change);
    assert_eq!(current["id"], versions[0]["id"]);
    assert_eq!(current["request"], Value::Null);
    assert_eq!(current["votes"], serde_json::json!([]));
    assert_eq!(change["phase"], "not-requested", "{status}");
    assert_eq!(change["review"]["verdict"], "no-review");
    assert_eq!(change["review"]["code_review"], Value::Null);
    assert_eq!(change["orphaned"], serde_json::json!([]));

    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_AGENT", "author-1")
        .args(["review", "status", &id])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let listing = String::from_utf8(output.stdout).unwrap();
    let marked: Vec<_> = listing
        .lines()
        .filter(|line| line.contains("(discarded)"))
        .collect();
    assert_eq!(marked.len(), 1, "{listing}");
    assert!(marked[0].trim_start().starts_with("PS 2 "), "{listing}");
    assert!(marked[0].contains(&second[..12]), "{listing}");

    assert_eq!(change["workflow"]["reviewers"], serde_json::json!([]));
    let refused = by(&fx, "author-1", &["review", "start", &id, "--ps", "2"], 1);
    assert_eq!(refused["code"], "discarded");
    own(&ws, "third", "3\n", "third");
    json(&fx.path, &["save", &id], 0);
    let saved = by(&fx, "author-1", &["review", "start", &id], 0);
    assert!(
        saved["summary"].as_str().unwrap().ends_with("ps=3"),
        "{saved}"
    );
}

#[test]
fn the_previous_patch_set_skips_a_discarded_request_and_vote() {
    let (fx, id, ws, first, second) = two_beside();
    clear(&fx, &id, &second);
    json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    clear(&fx, &id, &first);

    // PS 3 repeats the work of PS 1 on a newer main. PS 2 also has a CLEAR, but for different work.
    let old = git(&fx.path, &["rev-parse", "main"]);
    let target = commit(&fx.path, "upstream", "upstream\n", "main moves on");
    git(&ws, &["rebase", "-q", "--onto", &target, &old]);
    let saved = by(
        &fx,
        "author-1",
        &["change", "save", &id, "--base", &target],
        0,
    );
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["carried"], true,
        "{saved}"
    );
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["from"], first,
        "{saved}"
    );
    let status = by(&fx, "author-1", &["review", "status", &id], 0);
    let change = reviewed_change(&status);
    assert_eq!(change["patch_sets"][1]["request"]["by"], "author-1");
    assert_eq!(change["patch_sets"][1]["votes"][0]["value"], 2);
    assert_eq!(
        change["patch_sets"][0]["votes"].as_array().unwrap().len(),
        1
    );
    assert_eq!(change["patch_sets"][1]["discarded"], true);
    assert_eq!(change["patch_sets"][1]["head"], second);
    let current = current_patch_set(change);
    assert_eq!(current["number"], 3);
    assert_eq!(current["verdict"], "clear-carried", "{status}");
    assert_eq!(current["votes"][0]["carried_from"], format!("{id}/1"));
}

fn discard_with_finding(saved: bool) -> (crate::common::Fx, String, String, String) {
    let (fx, id, _, first, second) = two_beside();
    let (gone, kept, file, ps) = if saved {
        (second, first, "second", "2")
    } else {
        (first, second, "first", "1")
    };
    by(&fx, "author-1", &["review", "start", &id, "--ps", ps], 0);
    by(
        &fx,
        "rev-2",
        &[
            "review",
            "comment",
            "--head",
            &gone,
            "--file",
            file,
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Please revise",
        ],
        0,
    );
    json(&fx.path, &["repair", &id, "--discard-head", &gone], 0);
    (fx, id, gone, kept)
}

#[test]
fn discard_review_keeps_the_blocker_on_the_current_head_and_allows_resolution() {
    for saved in [false, true] {
        let (fx, id, gone, kept) = discard_with_finding(saved);
        let status = by(&fx, "author-1", &["review", "status", &id], 0);
        let change = reviewed_change(&status);
        let current = current_patch_set(change);
        assert_eq!(current["head"], kept, "{status}");
        assert_eq!(change["review"]["open"]["blocking"], 1, "{status}");
        // Schema 5 keeps the blocker on its source patch set and counts it against the current one.
        let source = &change["patch_sets"][if saved { 1 } else { 0 }];
        assert_eq!(source["discarded"], true, "{status}");
        assert_eq!(source["head"], gone, "{status}");
        let number = if saved { 2 } else { 1 };
        assert_eq!(source["number"], number);
        let finding = &source["findings"][0];
        assert_eq!(finding["id"], format!("{id}/{number}#c1"));
        assert_eq!(finding["severity"], "blocking");
        assert_eq!(finding["state"], "open");
        by(
            &fx,
            "author-1",
            &[
                "review",
                "resolve",
                "--head",
                &gone,
                "c1",
                "--resolved",
                "--by-head",
                &kept,
            ],
            0,
        );
        let done = by(&fx, "author-1", &["review", "status", &id], 0);
        let change = reviewed_change(&done);
        assert_eq!(current_patch_set(change)["head"], kept);
        assert_eq!(change["review"]["open"]["blocking"], 0, "{done}");
        let resolved = &change["patch_sets"][if saved { 1 } else { 0 }]["findings"][0];
        assert_eq!(resolved["id"], finding["id"]);
        assert_eq!(resolved["state"], "resolved");
        assert_eq!(resolved["resolution"]["commit"], kept);
    }
}

#[test]
fn discard_review_a_kept_clear_cannot_land_over_an_open_blocker() {
    let (fx, id, _, first, second) = two_beside();
    clear(&fx, &id, &second);
    by(&fx, "author-1", &["review", "start", &id, "--ps", "1"], 0);
    by(
        &fx,
        "rev-2",
        &[
            "review",
            "comment",
            "--head",
            &first,
            "--file",
            "first",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Please revise",
        ],
        0,
    );
    json(&fx.path, &["repair", &id, "--discard-head", &first], 0);
    let base = git(&fx.path, &["rev-parse", "main"]);
    let refused = json(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            "refs/heads/main",
            "--expect-head",
            &second,
            "--expect-target",
            &base,
        ],
        1,
    );
    assert_eq!(refused["error"]["code"], "review-required", "{refused}");
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), base);
}

#[test]
fn current_marker_after_discard_uses_the_frozen_predecessor() {
    let (fx, id, ws, first, second) = two_beside();
    json(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    own(&ws, "third", "3\n", "third");
    json(&fx.path, &["save", &id], 0);
    let latest = reference(&fx, &id, "head");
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
    write_record(&fx, &id, &doc);
    own(&ws, "fourth", "4\n", "fourth");
    let saved = json(&fx.path, &["save", &id], 0);
    let status = by(&fx, "author-1", &["review", "status", &id], 0);
    assert_eq!(
        reviewed_change(&status)["current"],
        format!("{id}/4"),
        "{saved} {status}"
    );
}
