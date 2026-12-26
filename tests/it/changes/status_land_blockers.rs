//! `stw status` open Changes: land blockers in the phase, the reason of unknown statistics and the attention count.
use std::{fs, path::Path, process::Command};

use serde_json::Value;

use super::change::{commit, fixture, gcommit, git, json as change, start};
use crate::common::Fx;

fn stw(repo: &Path, agent: &str, args: &[&str], exit: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env("STW_AGENT", agent)
        .env_remove("STW_MODEL")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn status(fx: &Fx) -> Value {
    let root = fx.path.to_str().unwrap();
    stw(
        &fx.path,
        "owner",
        &["status", "--root", root, "--offline"],
        0,
    )["repos"][0]
        .clone()
}

fn status_text(fx: &Fx) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["status", "--root", fx.path.to_str().unwrap(), "--offline"])
        .output()
        .unwrap();
    String::from_utf8(output.stdout).unwrap()
}

/// The attention reasons that come from open Changes; the fixture repository has others of its own.
fn change_reasons(fx: &Fx) -> Vec<String> {
    const OURS: [&str; 6] = [
        "unsaved",
        "changes-requested",
        "awaiting-clear",
        "ready-to-land",
        "blocked",
        "change-unknown",
    ];
    status(fx)["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap().to_owned())
        .filter(|r| OURS.contains(&r.as_str()))
        .collect()
}

fn row(fx: &Fx, id: &str) -> Value {
    status(fx)["open_changes"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
        .clone()
}

fn owned(ws: &Path, id: &str, file: &str) -> String {
    commit(
        ws,
        file,
        &format!("{file}\n"),
        &format!("Add {file}\n\nStw-Id: {id}"),
    )
}

fn clear(fx: &Fx, id: &str, head: &str) {
    stw(&fx.path, "terra-1", &["review", "start", id], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Checked the changed lines and test results.").unwrap();
    stw(
        &fx.path,
        "sol-1",
        &[
            "review",
            "post",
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

/// A saved change with one owned commit and a CLEAR.
pub(super) fn cleared(fx: &Fx) -> (String, std::path::PathBuf, String) {
    let (id, ws) = start(&fx.path);
    let head = owned(&ws, &id, "one");
    change(&ws, &["save", &id], 0);
    clear(fx, &id, &head);
    (id, ws, head)
}

fn dry_run(fx: &Fx, id: &str, exit: i32) -> Value {
    change(&fx.path, &["land", id, "--dry-run"], exit)
}

#[test]
fn a_clean_cleared_change_is_ready_to_land_and_land_agrees() {
    let fx = fixture();
    let (id, _ws, _) = cleared(&fx);
    let item = row(&fx, &id);
    assert_eq!(item["phase"], "ready-to-land", "{item}");
    assert!(item["land_blocker"].is_null(), "{item}");
    assert!(item["land_blocker_reason"].is_null(), "{item}");
    assert!(item["land_blocker_next"].is_null(), "{item}");
    assert_eq!(item["commit_count"], 1);
    assert!(item["stats_reason"].is_null(), "{item}");
    assert_eq!(dry_run(&fx, &id, 0)["outcome"], "planned");
}

#[test]
fn two_work_heads_with_a_clear_are_blocked_and_the_counts_say_why() {
    let fx = fixture();
    let (id, ws, _) = cleared(&fx);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    owned(&ws, &id, "two");
    change(&ws, &["save", &id], 0);
    let item = row(&fx, &id);
    // a clear of the new head does not exist, but the old one has it: the blocker must not depend on the review
    assert_eq!(dry_run(&fx, &id, 1)["error"]["code"], "several-work-heads");
    assert_ne!(item["phase"], "ready-to-land", "{item}");
    assert!(item["commit_count"].is_null(), "{item}");
    assert_eq!(item["stats_reason"], "several-work-heads", "{item}");
    let head = item["head"].as_str().unwrap().to_owned();
    clear(&fx, &id, &head);
    let item = row(&fx, &id);
    assert_eq!(item["phase"], "blocked", "{item}");
    assert_eq!(item["land_blocker"], "several-work-heads", "{item}");
    let reason = item["land_blocker_reason"].as_str().unwrap();
    assert!(reason.starts_with("2 work heads: "), "{item}");
    assert!(
        reason.contains(&head[..8]) && reason.contains(" and "),
        "{item}"
    );
    assert_eq!(
        item["land_blocker_next"],
        format!("stw change repair {id}"),
        "{item}"
    );
    let text = status_text(&fx);
    assert!(text.contains("land blocked: several-work-heads"), "{text}");
    assert!(
        text.contains("counts unknown: several-work-heads"),
        "{text}"
    );
}

#[test]
fn two_unsaved_heads_have_the_same_blocker_as_a_dry_landing() {
    for saved in [false, true] {
        let fx = fixture();
        let (id, ws) = if saved {
            let (id, ws, _) = cleared(&fx);
            git(&ws, &["checkout", "-q", "--detach", "main"]);
            (id, ws)
        } else {
            start(&fx.path)
        };
        owned(&ws, &id, "unsaved-one");
        git(&ws, &["checkout", "-q", "--detach", "main"]);
        owned(&ws, &id, "unsaved-two");
        let landing = dry_run(&fx, &id, 1);
        let reason = if saved {
            "commits-would-drop"
        } else {
            "several-work-heads"
        };
        assert_eq!(landing["error"]["code"], reason, "{landing}");
        let item = row(&fx, &id);
        assert_eq!(item["land_blocker"], reason, "{item}");
        if saved {
            assert_eq!(
                item["land_blocker_reason"], landing["error"]["message"],
                "{item}"
            );
            assert_eq!(
                item["land_blocker_next"], landing["next"][0]["command"],
                "{item}"
            );
        } else {
            assert!(
                item["land_blocker_reason"]
                    .as_str()
                    .unwrap()
                    .starts_with("2 work heads: "),
                "{item}"
            );
        }
    }
}

#[test]
fn two_saved_work_heads_take_precedence_over_the_unsaved_head() {
    let fx = fixture();
    let (id, ws, _) = cleared(&fx);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    let saved = owned(&ws, &id, "other");
    change(&ws, &["save", &id], 0);
    clear(&fx, &id, &saved);
    owned(&ws, &id, "unsaved");
    let item = row(&fx, &id);
    assert!(item["workflow"]["unsaved_head"].is_string(), "{item}");
    assert_eq!(dry_run(&fx, &id, 1)["error"]["code"], "several-work-heads");
    assert_eq!(item["land_blocker"], "several-work-heads", "{item}");
}

#[test]
fn unsaved_work_with_a_clear_is_blocked_and_counts_as_attention() {
    let fx = fixture();
    let (id, ws, _) = cleared(&fx);
    owned(&ws, &id, "two");
    let item = row(&fx, &id);
    assert_eq!(item["phase"], "blocked", "{item}");
    assert_eq!(item["land_blocker"], "unsaved", "{item}");
    assert_eq!(
        item["land_blocker_reason"], "the worktree is ahead of the saved head",
        "{item}"
    );
    assert_eq!(
        item["land_blocker_next"],
        format!("stw change save {id}"),
        "{item}"
    );
    assert!(status_text(&fx).contains("land blocked: unsaved"));
    assert_eq!(change_reasons(&fx), ["unsaved", "blocked"]);
}

#[test]
fn a_commit_with_another_changes_trailer_gives_the_foreign_commit_reason() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let (other, other_ws) = start(&fx.path);
    // the commit has the trailer of another open change that records it as its head: no own commit, so save leaves it
    let theirs = gcommit(
        &ws,
        "one",
        "1\n",
        &format!("Other trailer\n\nStw-Id: {other}"),
    );
    git(&other_ws, &["checkout", "-q", "--detach", &theirs]);
    change(&other_ws, &["save", &other], 0);
    change(&ws, &["save", &id], 0);
    let item = row(&fx, &id);
    assert!(item["commit_count"].is_null(), "{item}");
    assert_eq!(item["stats_reason"], "foreign-commit", "{item}");
}

#[test]
fn open_change_states_are_attention_reasons_but_waiting_for_review_is_not() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let head = owned(&ws, &id, "one");
    change(&ws, &["save", &id], 0);
    stw(&fx.path, "terra-1", &["review", "start", &id], 0);
    assert_eq!(row(&fx, &id)["phase"], "awaiting-review");
    assert_eq!(change_reasons(&fx), Vec::<String>::new());
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Checked the changed lines and test results.").unwrap();
    stw(
        &fx.path,
        "sol-1",
        &[
            "review",
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=-1",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(row(&fx, &id)["phase"], "changes-requested");
    assert_eq!(change_reasons(&fx), ["changes-requested"]);
    stw(
        &fx.path,
        "sol-1",
        &[
            "review",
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
    assert_eq!(row(&fx, &id)["phase"], "ready-to-land");
    assert_eq!(change_reasons(&fx), ["ready-to-land"]);
}

fn post(fx: &Fx, agent: &str, head: &str, vote: &str) {
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Checked the changed lines and test results.").unwrap();
    stw(
        &fx.path,
        agent,
        &[
            "review",
            "post",
            "--head",
            head,
            "--vote",
            vote,
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
}

fn requested(fx: &Fx) -> (String, std::path::PathBuf, String) {
    let (id, ws) = start(&fx.path);
    let head = owned(&ws, &id, "one");
    change(&ws, &["save", &id], 0);
    stw(&fx.path, "terra-1", &["review", "start", &id], 0);
    (id, ws, head)
}

#[test]
fn a_vote_that_is_no_clear_makes_the_phase_awaiting_clear() {
    let fx = fixture();
    // no vote yet
    let (id, ws, head) = requested(&fx);
    assert_eq!(row(&fx, &id)["phase"], "awaiting-review");
    // +1 of an independent reviewer
    post(&fx, "sol-1", &head, "Code-Review=+1");
    let item = row(&fx, &id);
    assert_eq!(item["phase"], "awaiting-clear", "{item}");
    assert_eq!(
        item["workflow"]["next_action"], "need-independent-clear",
        "{item}"
    );
    assert_eq!(change_reasons(&fx), ["awaiting-clear"]);
    // a CLEAR of the independent reviewer
    post(&fx, "sol-1", &head, "Code-Review=+2");
    assert_eq!(row(&fx, &id)["phase"], "ready-to-land");
    // a new patch set without a vote after an earlier review
    let second = owned(&ws, &id, "two");
    change(&ws, &["save", &id], 0);
    assert_eq!(row(&fx, &id)["head"], second.as_str());
    assert_eq!(row(&fx, &id)["phase"], "awaiting-re-review");
    // the +1 belongs to the old patch set: the vote of the current one decides
    post(&fx, "sol-1", &second, "Code-Review=+1");
    assert_eq!(row(&fx, &id)["phase"], "awaiting-clear");
}

#[test]
fn a_clear_of_the_author_is_awaiting_clear_and_findings_stay_changes_requested() {
    let fx = fixture();
    let (id, _ws, head) = requested(&fx);
    post(&fx, "terra-1", &head, "Code-Review=+2");
    let item = row(&fx, &id);
    assert_eq!(item["phase"], "awaiting-clear", "{item}");
    post(&fx, "sol-1", &head, "Code-Review=-1");
    assert_eq!(row(&fx, &id)["phase"], "changes-requested");
}

#[test]
fn an_open_change_item_names_its_base_and_worktree_but_no_target() {
    let fx = fixture();
    let (id, ws, _) = cleared(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let item = row(&fx, &id);
    assert_eq!(item["base"], base.as_str(), "{item}");
    assert_eq!(
        fs::canonicalize(item["worktree"].as_str().unwrap()).unwrap(),
        fs::canonicalize(&ws).unwrap(),
        "{item}"
    );
    // the record does not keep the target of `land --into`: nothing is guessed
    assert!(
        item.get("into").is_none() && item.get("target").is_none(),
        "{item}"
    );
}

#[test]
fn an_open_change_without_a_recorded_base_reports_an_explicit_null() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    // Simulate incomplete metadata in an otherwise valid, local draft. Only read status afterwards.
    let reference = format!("refs/stw/changes/{id}/meta");
    let mut meta = super::change::record(&fx, &id);
    meta["facts"]
        .as_array_mut()
        .unwrap()
        .retain(|fact| fact["k"] != "base");
    let file = fx.path.join(".git/missing-base.json");
    fs::write(&file, serde_json::to_vec(&meta).unwrap()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &reference, &blob]);
    let item = row(&fx, &id);
    assert_eq!(item.get("base"), Some(&Value::Null), "{item}");
}

#[test]
fn a_new_patch_set_after_a_clear_says_review_outdated() {
    let fx = fixture();
    let (id, ws, first) = cleared(&fx);
    let second = owned(&ws, &id, "two");
    change(&ws, &["save", &id], 0);
    let item = row(&fx, &id);
    assert_eq!(item["phase"], "awaiting-re-review", "{item}");
    assert_eq!(item["land_blocker"], "review-outdated", "{item}");
    assert_eq!(
        item["land_blocker_reason"],
        format!(
            "the CLEAR is on {}, the saved head is {}",
            &first[..8],
            &second[..8]
        ),
        "{item}"
    );
    assert_eq!(
        item["land_blocker_next"],
        format!("stw review status {id}"),
        "{item}"
    );
}

#[test]
fn a_child_of_an_unlanded_base_says_waiting_for_base() {
    let fx = fixture();
    let (parent, _pws, parent_head) = cleared(&fx);
    let doc = change(
        &fx.path,
        &["start", "--name", "Child", "--base", &parent_head],
        0,
    );
    let id = doc["change"]["id"].as_str().unwrap().to_owned();
    let ws = Path::new(doc["change"]["worktree"].as_str().unwrap()).to_path_buf();
    let head = owned(&ws, &id, "child");
    change(&ws, &["save", &id], 0);
    clear(&fx, &id, &head);
    let item = row(&fx, &id);
    assert_eq!(item["phase"], "waiting-for-base", "{item}");
    assert_eq!(item["land_blocker"], "waiting-for-base", "{item}");
    assert_eq!(
        item["land_blocker_reason"],
        format!("waits for its base change {parent} to land"),
        "{item}"
    );
    assert_eq!(
        item["land_blocker_next"],
        format!("stw change land {parent}"),
        "{item}"
    );
}

#[test]
fn a_walk_of_another_record_into_main_does_not_hide_the_commit_count() {
    let fx = fixture();
    let (other, _) = start(&fx.path);
    let (id, _ws, head) = cleared(&fx);
    // main holds the work, and an earlier form of the other change lies on top of it
    git(&fx.path, &["reset", "-q", "--hard", &head]);
    let tree = format!("{head}^{{tree}}");
    let old = git(&fx.path, &["commit-tree", &tree, "-p", &head, "-m", "old"]);
    let pred = format!("refs/stw/changes/{other}/pred/1");
    git(&fx.path, &["update-ref", &pred, &old]);
    let item = row(&fx, &id);
    assert_eq!(item["commit_count"], 1, "{item}");
}
