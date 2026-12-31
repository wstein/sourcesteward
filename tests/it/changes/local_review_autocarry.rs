//! A CLEAR is carried over a pure rebase by `stw change prepare`, `stw change save` (also the save that other
//! commands such as `review start` run on their own) and `stw review carry`, and by nothing else.
use super::change::start_on;
use std::{fs, path::Path, process::Command};

use serde_json::Value;

use super::change::{commit, fixture, gcommit, git, json as change, start};
use crate::common::Fx;

pub(super) const TARGET: &str = "refs/heads/staging";

pub(super) fn run(repo: &Path, agent: &str, args: &[&str], exit: i32) -> Value {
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

pub(super) fn review(repo: &Path, agent: &str, args: &[&str], exit: i32) -> Value {
    let mut all = vec!["review"];
    all.extend(args);
    run(repo, agent, &all, exit)
}

pub(super) fn vote(fx: &Fx, agent: &str, head: &str, vote: &str) {
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Checked the changed lines and test results.").unwrap();
    review(
        &fx.path,
        agent,
        &[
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

pub(super) const LINES: &str = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\n";

pub(super) fn lines_fixture() -> Fx {
    let fx = fixture();
    commit(&fx.path, "lines.txt", LINES, "Add lines");
    fx
}

/// A saved change with one commit that has an open request and a CLEAR of `sol-1`.
pub(super) fn cleared(fx: &Fx) -> (String, std::path::PathBuf, String) {
    let (id, ws) = start_on(&fx.path, TARGET);
    let head = commit(
        &ws,
        "lines.txt",
        &LINES.replace("l6\n", "l6\nmine\n"),
        "Work one",
    );
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(fx, "sol-1", &head, "Code-Review=+2");
    (id, ws, head)
}

/// Move the target forward by one commit that touches `file` and return its id.
pub(super) fn advance(fx: &Fx, file: &str, content: &str) -> String {
    let tip = commit(&fx.path, file, content, "Upstream");
    git(&fx.path, &["branch", "-f", "staging", &tip]);
    tip
}

fn prepare(fx: &Fx, agent: &str, id: &str, head: &str, target: &str) -> Value {
    run(
        &fx.path,
        agent,
        &[
            "change",
            "prepare",
            id,
            "--into",
            TARGET,
            "--expect-head",
            head,
            "--expect-target",
            target,
        ],
        0,
    )
}

fn version(fx: &Fx, id: &str, index: usize) -> Value {
    review(&fx.path, "terra-1", &["status", id], 0)["data"]["items"][0]["patch_sets"][index].clone()
}

fn assert_carried(fx: &Fx, id: &str, report: &Value, from: &str, index: usize) {
    let to = report["head"].as_str().unwrap();
    assert_eq!(report["carry"]["carried"], true, "{report}");
    assert_eq!(report["carry"]["from"], from);
    let ps = version(fx, id, index);
    assert_eq!(ps["head"], to);
    assert_eq!(ps["verdict"], "clear-carried");
    assert_eq!(ps["votes"][0]["by"], "sol-1");
    let line = ps["votes"][0]["text"].as_str().unwrap();
    assert!(
        line.starts_with(&format!("Carried-over: from={from} to={to} patch-id=")),
        "{line}"
    );
    assert!(line.ends_with(" pr=none"), "{line}");
    let check = review(&fx.path, "terra-1", &["check", id], 0);
    assert_eq!(check["judgment"], "clear-carried");
    assert_eq!(check["submittable"], true);
}

fn assert_not_carried(fx: &Fx, id: &str, report: &Value, index: usize, verdict: &str) {
    assert_eq!(report["carry"]["carried"], false, "{report}");
    let ps = version(fx, id, index);
    assert_eq!(ps["head"], report["head"]);
    assert_eq!(ps["verdict"], verdict);
    assert!(ps["votes"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["carried_from"].is_null()));
    review(&fx.path, "terra-1", &["check", id], 2);
}

#[test]
fn prepare_carries_a_clear_over_a_pure_rebase_and_again_over_the_next_one() {
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    let first = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &first);
    assert_eq!(report["disposition"], "rebased");
    assert_carried(&fx, &id, &report, &old, 1);
    assert_eq!(report["carry"]["patch_id"].as_str().unwrap().len(), 40);
    let carried = report["head"].as_str().unwrap().to_owned();
    // the carrier is the author; the reviewer of the original stays the reviewer
    let meta = format!("refs/stw/review/{id}/meta");
    let action = git(&fx.path, &["show", "-s", "--format=%B", &meta]);
    assert!(action.lines().any(|line| line == "Stw-Action: carry"));
    assert!(action.lines().any(|line| line == "Stw-Agent: terra-1"));
    assert_eq!(version(&fx, &id, 1)["by"]["value"], "terra-1");

    let second = advance(&fx, "upstream2", "two\n");
    let report = prepare(&fx, "terra-1", &id, &carried, &second);
    assert_carried(&fx, &id, &report, &carried, 2);
}

fn land_reviewed(fx: &Fx, id: &str, head: &str, target: &str, exit: i32) -> Value {
    change(
        &fx.path,
        &[
            "land",
            id,
            "--reviewed",
            "--into",
            TARGET,
            "--expect-head",
            head,
            "--expect-target",
            target,
        ],
        exit,
    )
}

#[test]
fn a_rebase_that_changed_the_content_records_the_base_and_carries_nothing() {
    let fx = lines_fixture();
    let (id, ws, old) = cleared(&fx);
    let tip = commit(&fx.path, "upstream", "one\n", "Upstream");
    git(&ws, &["rebase", "-q", &tip]);
    fs::write(ws.join("lines.txt"), LINES.replace("l6\n", "l6\nother\n")).unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "--amend", "--no-edit"]);
    let saved = run(&ws, "terra-1", &["change", "save", &id], 0);
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["base"],
        tip.as_str(),
        "{saved}"
    );
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["reason"], "patch-id-differs",
        "{saved}"
    );
    let ps = version(&fx, &id, 1);
    assert_ne!(ps["head"], old.as_str());
    assert_eq!(ps["verdict"], "no-review", "{ps}");
    review(&fx.path, "terra-1", &["check", &id], 2);
}

#[test]
fn land_reviewed_accepts_a_clear_that_stw_carried_over_a_pure_rebase() {
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    let new = report["head"].as_str().unwrap().to_owned();
    assert_carried(&fx, &id, &report, &old, 1);
    land_reviewed(&fx, &id, &new, &tip, 0);
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), new);
}

#[test]
fn land_reviewed_refuses_what_carried_nothing() {
    // the carry failed (changed patch-id): there is no review of the new head
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    let tip = advance(&fx, "lines.txt", &LINES.replace("l4\n", "L4\n"));
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    let new = report["head"].as_str().unwrap().to_owned();
    assert_not_carried(&fx, &id, &report, 1, "no-review");
    let refused = land_reviewed(&fx, &id, &new, &tip, 2);
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), tip);

    // no review at all
    let fx = lines_fixture();
    let (id, ws) = start_on(&fx.path, TARGET);
    let head = commit(&ws, "other.txt", "x\n", "Work one");
    change(&ws, &["save", &id], 0);
    let tip = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&fx.path, &["branch", "-f", "staging", &tip]);
    let refused = land_reviewed(&fx, &id, &head, &tip, 2);
    assert_eq!(refused["error"]["code"], "review-required");
}

#[test]
fn a_carry_does_not_cover_a_head_that_came_after_it() {
    let fx = lines_fixture();
    let (id, ws, old) = cleared(&fx);
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    assert_carried(&fx, &id, &report, &old, 1);
    commit(&ws, "more.txt", "more\n", "More work");
    run(&ws, "terra-1", &["change", "save", &id], 0);
    let added = git(&ws, &["rev-parse", "HEAD"]);
    let refused = land_reviewed(&fx, &id, &added, &tip, 2);
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), tip);
}

#[test]
fn findings_after_a_carry_stop_land_reviewed() {
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    let new = report["head"].as_str().unwrap().to_owned();
    assert_carried(&fx, &id, &report, &old, 1);
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &new, "--vote", "Code-Review=-1"],
        0,
    );
    assert_eq!(version(&fx, &id, 1)["verdict"], "findings");
    let refused = land_reviewed(&fx, &id, &new, &tip, 2);
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), tip);
}

#[test]
fn a_chain_with_findings_in_between_does_not_reach_land_reviewed() {
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    let first = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &first);
    let middle = report["head"].as_str().unwrap().to_owned();
    assert_carried(&fx, &id, &report, &old, 1);
    // FINDINGS on the middle link of the chain, then the next rebase
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &middle, "--vote", "Code-Review=-1"],
        0,
    );
    let second = advance(&fx, "upstream2", "two\n");
    let report = prepare(&fx, "terra-1", &id, &middle, &second);
    let new = report["head"].as_str().unwrap().to_owned();
    assert_eq!(report["carry"]["carried"], false, "{report}");
    let refused = land_reviewed(&fx, &id, &new, &second, 2);
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), second);
}

#[test]
fn a_carry_by_the_author_or_of_the_authors_own_clear_does_not_land() {
    // the CLEAR is the author's own: nothing is carried
    let fx = lines_fixture();
    let (id, ws) = start_on(&fx.path, TARGET);
    let old = commit(&ws, "other.txt", "x\n", "Work one");
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(&fx, "terra-1", &old, "Code-Review=+2");
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    let new = report["head"].as_str().unwrap().to_owned();
    assert_eq!(report["carry"]["reason"], "reviewer-not-independent");
    let refused = land_reviewed(&fx, &id, &new, &tip, 2);
    assert_eq!(refused["error"]["code"], "review-required");

    // the reviewer carries their own CLEAR: nothing is carried
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "sol-1", &id, &old, &tip);
    let new = report["head"].as_str().unwrap().to_owned();
    assert_eq!(report["carry"]["reason"], "reviewer-not-independent");
    let refused = land_reviewed(&fx, &id, &new, &tip, 2);
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), tip);
}

#[test]
fn a_changed_patch_id_is_not_carried() {
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    // l4 is a context line of the change: the rebase is clean, the diff of the change is another one
    let tip = advance(&fx, "lines.txt", &LINES.replace("l4\n", "L4\n"));
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    assert_eq!(report["disposition"], "rebased", "{report}");
    assert_eq!(report["carry"]["reason"], "patch-id-differs");
    assert_not_carried(&fx, &id, &report, 1, "no-review");
    assert!(report["review_start"].is_array());
}

#[test]
fn a_clear_of_the_author_is_not_carried() {
    let fx = lines_fixture();
    let (id, ws) = start(&fx.path);
    let old = commit(&ws, "other.txt", "x\n", "Work one");
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(&fx, "terra-1", &old, "Code-Review=+2");
    assert_eq!(version(&fx, &id, 0)["verdict"], "unverified-author");
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    assert_eq!(report["carry"]["reason"], "reviewer-not-independent");
    assert_not_carried(&fx, &id, &report, 1, "no-review");
}

#[test]
fn the_reviewer_cannot_be_the_one_who_carries() {
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "sol-1", &id, &old, &tip);
    assert_eq!(report["carry"]["reason"], "reviewer-not-independent");
    assert_not_carried(&fx, &id, &report, 1, "no-review");
}

#[test]
fn findings_and_a_clear_of_an_older_head_are_not_carried() {
    let fx = lines_fixture();
    let (id, _ws, first) = cleared(&fx);
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &first, "--vote", "Code-Review=-1"],
        0,
    );
    assert_eq!(version(&fx, &id, 0)["verdict"], "findings");
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &first, &tip);
    assert_eq!(report["carry"]["reason"], "source-not-clear");
    assert_not_carried(&fx, &id, &report, 1, "no-review");

    // a CLEAR of the head before the previous one: the message is amended, the diff stays the same
    let fx = lines_fixture();
    let (id, ws2, first) = cleared(&fx);
    git(
        &ws2,
        &["commit", "-q", "--amend", "-m", "Work one, reworded"],
    );
    run(&ws2, "terra-1", &["change", "save", &id], 0);
    let second = git(&ws2, &["rev-parse", "HEAD"]);
    assert_ne!(first, second);
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &second, &tip);
    assert!(report.get("carry").is_none(), "{report}");
    assert_eq!(version(&fx, &id, 2)["verdict"], "no-review");
    assert_eq!(version(&fx, &id, 0)["verdict"], "clear");
    review(&fx.path, "terra-1", &["check", &id], 2);
}

#[test]
fn an_abandoned_request_is_not_carried() {
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    review(&fx.path, "terra-1", &["abandon", &id], 0);
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    assert_eq!(report["carry"]["reason"], "request-not-open");
    assert_not_carried(&fx, &id, &report, 1, "no-review");
}

#[test]
fn work_added_after_a_carry_is_not_carried_by_the_next_rebase() {
    let fx = lines_fixture();
    let (id, ws, old) = cleared(&fx);
    let first = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &first);
    assert_carried(&fx, &id, &report, &old, 1);
    let carried = report["head"].as_str().unwrap().to_owned();
    commit(&ws, "more.txt", "more\n", "More work");
    run(&ws, "terra-1", &["change", "save", &id], 0);
    let added = git(&ws, &["rev-parse", "HEAD"]);
    let second = advance(&fx, "upstream2", "two\n");
    let report = prepare(&fx, "terra-1", &id, &added, &second);
    // the patch set before this rebase has no review action: nothing to carry from
    assert!(report.get("carry").is_none(), "{report}");
    assert_eq!(version(&fx, &id, 3)["verdict"], "no-review");
    review(&fx.path, "terra-1", &["check", &id], 2);
    assert_eq!(version(&fx, &id, 1)["head"], carried);
    assert_eq!(version(&fx, &id, 1)["verdict"], "clear-carried");
}

/// Two independent commits with a CLEAR on the second; `rewrite` rebuilds them on a newer base by hand, then
/// `stw change save --base NEWER` records the rewrite as carrier `terra-1`.
fn rewritten(rewrite: &dyn Fn(&Path, &str, &str, &str)) -> (Fx, String, Value) {
    let fx = lines_fixture();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one.txt", "1\n", &format!("Work one\n\nStw-Id: {id}"));
    let two = commit(&ws, "two.txt", "2\n", &format!("Work two\n\nStw-Id: {id}"));
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(&fx, "sol-1", &two, "Code-Review=+2");
    let tip = advance(&fx, "upstream", "one\n");
    git(&ws, &["checkout", "-q", "--detach", &tip]);
    rewrite(&ws, &one, &two, &id);
    let saved = run(&ws, "terra-1", &["change", "save", &id, "--base", &tip], 0);
    (fx, id, saved)
}

#[test]
fn save_carries_after_a_git_rebase_that_it_recognizes() {
    let fx = lines_fixture();
    let (id, ws, old) = cleared(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let tip = advance(&fx, "upstream", "one\n");
    git(&ws, &["rebase", "-q", "--onto", &tip, &base]);
    let saved = run(&ws, "terra-1", &["change", "save", &id], 0);
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["kind"], "rebase",
        "{saved}"
    );
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["carried"], true,
        "{saved}"
    );
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["from"],
        old
    );
    assert_eq!(version(&fx, &id, 1)["verdict"], "clear-carried");
    assert_eq!(version(&fx, &id, 1)["votes"][0]["by"], "sol-1");
    review(&fx.path, "terra-1", &["check", &id], 0);
}

fn unnamed(repo: &Path, args: &[&str], exit: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env_remove("STW_AGENT")
        .env_remove("STW_ACTOR")
        .stdin(std::process::Stdio::null())
        .arg("change")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    if exit == 2 {
        assert_eq!(doc["error"]["code"], "actor-required", "{doc}");
        assert!(doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("STW_ACTOR"));
        assert_eq!(doc["writes"], serde_json::json!([]));
    }
    doc
}

#[test]
fn unnamed_stack_moves_refuse_before_autosave_even_in_the_preview() {
    let fx = lines_fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "work", "work\n", "Work");
    let before = crate::common::tree_snapshot(&fx.path);
    for action in ["rebase", "restack"] {
        for extra in [&[][..], &["--onto", "main"]] {
            for preview in [true, false] {
                let mut args = vec![action, &id];
                args.extend_from_slice(extra);
                if preview {
                    args.push("--dry-run");
                }
                unnamed(&fx.path, &args, 2);
                assert_eq!(crate::common::tree_snapshot(&fx.path), before);
            }
        }
    }
}

#[test]
fn unnamed_rewrites_are_allowed_before_a_clear() {
    let fx = lines_fixture();
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, "a", "one\n", "One");
    unnamed(&ws, &["save", &id], 0);
    let args = ["rewrite", "reword", &head, "-m", "New heading"];
    let plan = unnamed(&ws, &args, 0);
    let mut apply = args.to_vec();
    apply.extend(["--apply", "--plan-sum", plan["plan_sum"].as_str().unwrap()]);
    unnamed(&ws, &apply, 0);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let tip = advance(&fx, "upstream", "one\n");
    git(&ws, &["rebase", "-q", "--onto", &tip, &base]);
    unnamed(&ws, &["save", &id, "--dry-run"], 0);
    unnamed(&ws, &["save", &id], 0);
}

#[test]
fn unnamed_prepare_only_refuses_a_rebase_of_a_clear() {
    let fx = lines_fixture();
    let (id, _, head) = cleared(&fx);
    let tip = advance(&fx, "upstream", "one\n");
    let before = crate::common::tree_snapshot(&fx.path);
    unnamed(
        &fx.path,
        &[
            "prepare",
            &id,
            "--into",
            TARGET,
            "--expect-head",
            &head,
            "--expect-target",
            &tip,
        ],
        2,
    );
    assert_eq!(crate::common::tree_snapshot(&fx.path), before);
    assert_eq!(version(&fx, &id, 0)["verdict"], "clear");
}

#[test]
fn unnamed_prepare_without_replay_keeps_a_clear() {
    let fx = lines_fixture();
    let (id, ws, head) = cleared(&fx);
    let base = git(&ws, &["rev-parse", "HEAD^"]);
    git(&fx.path, &["update-ref", TARGET, &base]);
    unnamed(
        &fx.path,
        &[
            "prepare",
            &id,
            "--into",
            TARGET,
            "--expect-head",
            &head,
            "--expect-target",
            &base,
        ],
        0,
    );
    assert_eq!(version(&fx, &id, 0)["verdict"], "clear");
}

#[test]
fn unnamed_reword_checks_the_review_before_planning_and_applying() {
    let fx = lines_fixture();
    let (id, ws, head) = cleared(&fx);
    let args = ["rewrite", "reword", &head, "-m", "New heading"];
    let sum = run(
        &ws,
        "terra-1",
        &["change", "rewrite", "reword", &head, "-m", "New heading"],
        0,
    )["plan_sum"]
        .as_str()
        .unwrap()
        .to_owned();
    let before = crate::common::tree_snapshot(&fx.path);
    unnamed(&ws, &args, 2);
    let mut apply = args.to_vec();
    apply.extend(["--apply", "--plan-sum", &sum]);
    unnamed(&ws, &apply, 2);
    assert_eq!(crate::common::tree_snapshot(&fx.path), before);
    assert_eq!(version(&fx, &id, 0)["verdict"], "clear");
}

#[test]
fn unnamed_land_propagates_the_actor_refusal_before_auto_save() {
    let fx = lines_fixture();
    let (id, ws, head) = cleared(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let tip = advance(&fx, "upstream", "one\n");
    git(&ws, &["rebase", "-q", "--onto", &tip, &base]);
    let before = crate::common::tree_snapshot(&fx.path);
    unnamed(&fx.path, &["land", &id, "--into", "staging"], 2);
    assert_eq!(crate::common::tree_snapshot(&fx.path), before);
    assert_eq!(version(&fx, &id, 0)["head"], head);
    assert_eq!(version(&fx, &id, 0)["verdict"], "clear");
}

#[test]
fn unnamed_save_of_a_rewrite_preserves_the_clear() {
    let fx = lines_fixture();
    let (id, ws, _) = cleared(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let tip = advance(&fx, "upstream", "one\n");
    git(&ws, &["rebase", "-q", "--onto", &tip, &base]);
    let before = crate::common::tree_snapshot(&fx.path);
    for args in [vec!["save", id.as_str(), "--dry-run"], vec!["save", &id]] {
        unnamed(&ws, &args, 2);
        assert_eq!(crate::common::tree_snapshot(&fx.path), before);
    }
    assert_eq!(version(&fx, &id, 0)["verdict"], "clear");
    let saved = run(&ws, "terra-1", &["change", "save", &id], 0);
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["carried"],
        true
    );
    assert_eq!(version(&fx, &id, 1)["verdict"], "clear-carried");
}

#[test]
fn save_with_a_named_base_carries_equal_commits_in_the_same_order() {
    let (fx, id, saved) = rewritten(&|ws, one, two, _id| {
        git(ws, &["cherry-pick", one, two]);
    });
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["carried"], true,
        "{saved}"
    );
    assert_eq!(version(&fx, &id, 1)["verdict"], "clear-carried");
    review(&fx.path, "terra-1", &["check", &id], 0);
}

#[test]
fn reordered_or_squashed_commits_with_the_same_total_diff_are_not_carried() {
    let (fx, id, saved) = rewritten(&|ws, one, two, _id| {
        git(ws, &["cherry-pick", two, one]);
    });
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["carried"], false,
        "{saved}"
    );
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["reason"],
        "range-diff-not-equal"
    );
    assert_eq!(version(&fx, &id, 1)["verdict"], "no-review");
    review(&fx.path, "terra-1", &["check", &id], 2);

    let (fx, id, saved) = rewritten(&|ws, one, two, id| {
        git(ws, &["cherry-pick", "--no-commit", one, two]);
        git(
            ws,
            &[
                "commit",
                "-qm",
                &format!("Work one and two\n\nStw-Id: {id}"),
            ],
        );
    });
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["carried"], false,
        "{saved}"
    );
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["reason"],
        "range-diff-not-equal"
    );
    review(&fx.path, "terra-1", &["check", &id], 2);
}

#[test]
fn a_rewrite_with_a_changed_diff_is_not_carried() {
    let (fx, id, saved) = rewritten(&|ws, one, two, _id| {
        git(ws, &["cherry-pick", one, two]);
        fs::write(ws.join("two.txt"), "2\nextra\n").unwrap();
        git(ws, &["add", "-A"]);
        git(ws, &["commit", "-q", "--amend", "--no-edit"]);
    });
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["carried"], false,
        "{saved}"
    );
    assert_eq!(version(&fx, &id, 1)["verdict"], "no-review");
    review(&fx.path, "terra-1", &["check", &id], 2);
}

/// ps1 has a CLEAR of `sol-1`, ps2 (a pure rebase) carries it and gets FINDINGS of `sol-2`, ps3 is the next pure
/// rebase and carries nothing. Returns (id, ps1 head, ps3 head, target tip).
fn findings_in_the_middle(fx: &Fx) -> (String, String, String, String) {
    let (id, _ws, first) = cleared(fx);
    let tip = advance(fx, "upstream", "one\n");
    let report = prepare(fx, "terra-1", &id, &first, &tip);
    let middle = report["head"].as_str().unwrap().to_owned();
    assert_carried(fx, &id, &report, &first, 1);
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &middle, "--vote", "Code-Review=-1"],
        0,
    );
    let tip = advance(fx, "upstream2", "two\n");
    let report = prepare(fx, "terra-1", &id, &middle, &tip);
    assert_eq!(report["carry"]["carried"], false, "{report}");
    let last = report["head"].as_str().unwrap().to_owned();
    (id, first, last, tip)
}

#[test]
fn a_manual_carry_over_a_patch_set_with_findings_is_refused() {
    let fx = lines_fixture();
    let (id, first, last, tip) = findings_in_the_middle(&fx);
    let refused = review(
        &fx.path,
        "terra-1",
        &["carry", "--from", &first, "--to", &last],
        2,
    );
    assert_eq!(refused["code"], "carry-not-adjacent", "{refused}");
    assert_eq!(version(&fx, &id, 2)["verdict"], "no-review");
    let refused = land_reviewed(&fx, &id, &last, &tip, 2);
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), tip);
}

#[test]
fn a_manual_carry_has_the_conditions_of_the_automatic_one() {
    // the CLEAR of sol-1 may not be carried by sol-1, and the author's own CLEAR not at all
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "sol-1", &id, &old, &tip);
    let new = report["head"].as_str().unwrap().to_owned();
    assert_eq!(report["carry"]["reason"], "reviewer-not-independent");
    let refused = review(
        &fx.path,
        "sol-1",
        &["carry", "--from", &old, "--to", &new],
        2,
    );
    assert_eq!(refused["code"], "reviewer-not-independent", "{refused}");
    let refused = land_reviewed(&fx, &id, &new, &tip, 2);
    assert_eq!(refused["error"]["code"], "review-required");
}

/// A carry row that skips the patch set with FINDINGS, as an older stw could write it: the row of ps2's carry
/// with head and patch set of ps3 (its first row, sequence 1) and `from` of ps1.
fn forge_skipping_carry(fx: &Fx, id: &str, first: &str, last: &str, base: &str) {
    let meta = format!("refs/stw/review/{id}/meta");
    let tip = git(&fx.path, &["rev-parse", &meta]);
    let tree = git(&fx.path, &["rev-parse", &format!("{tip}^{{tree}}")]);
    let carry = git(
        &fx.path,
        &[
            "log",
            "--format=%H",
            "--grep=^Review action: carry",
            "-1",
            &meta,
        ],
    );
    let message = git(&fx.path, &["show", "-s", "--format=%B", &carry]);
    let patch = message
        .lines()
        .find_map(|line| line.strip_prefix("Stw-Patch-Id: "))
        .unwrap()
        .to_owned();
    let body = format!("Carried-over: from={first} to={last} patch-id={patch} pr=none");
    let message = message
        .lines()
        .map(|line| {
            if line.starts_with("Stw-Sequence: ") {
                "Stw-Sequence: 1".to_owned()
            } else if line.starts_with("Stw-Patch-Set: ") {
                "Stw-Patch-Set: 3".to_owned()
            } else if line.starts_with("Stw-Head: ") {
                format!("Stw-Head: {last}")
            } else if line.starts_with("Stw-Base: ") {
                format!("Stw-Base: {base}")
            } else if line.starts_with("Stw-From: ") {
                format!("Stw-From: {first}")
            } else if line.starts_with("Stw-Body: ") {
                format!("Stw-Body: {}", serde_json::to_string(&body).unwrap())
            } else {
                line.to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let forged = git(
        &fx.path,
        &[
            "commit-tree",
            &tree,
            "-p",
            &tip,
            "-p",
            last,
            "-p",
            base,
            "-m",
            &message,
        ],
    );
    git(&fx.path, &["update-ref", &meta, &forged, &tip]);
}

#[test]
fn land_reviewed_follows_the_whole_chain_of_a_carried_clear() {
    let fx = lines_fixture();
    let (id, first, last, tip) = findings_in_the_middle(&fx);
    forge_skipping_carry(&fx, &id, &first, &last, &tip);
    // the record says clear-carried for ps3 and check passes: the chain is what refuses
    assert_eq!(version(&fx, &id, 2)["verdict"], "clear-carried");
    let refused = land_reviewed(&fx, &id, &last, &tip, 2);
    assert_eq!(refused["error"]["code"], "review-required");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("FINDINGS"),
        "{refused}"
    );
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), tip);
}

#[test]
fn prepare_carries_a_clear_over_a_rebase_when_the_target_changed_a_moved_file() {
    let fx = lines_fixture();
    let (id, ws) = start(&fx.path);
    std::fs::rename(ws.join("lines.txt"), ws.join("moved.txt")).unwrap();
    change(
        &ws,
        &["commit", "-m", "Move lines", "--", "lines.txt", "moved.txt"],
        0,
    );
    let old = git(&ws, &["rev-parse", "HEAD"]);
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(&fx, "sol-1", &old, "Code-Review=+2");
    let tip = advance(&fx, "lines.txt", &LINES.replace("l1\n", "L1\n"));
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    assert_eq!(report["disposition"], "rebased", "{report}");
    assert_carried(&fx, &id, &report, &old, 1);
}

/// A change whose saved head `old` has no `Stw-Id` (the main line holds it for a moment, so that save leaves it as it is)
/// with a request and a CLEAR; main is then put back, so that the next save adds the trailer. Returns (id, worktree, old).
fn cleared_without_trailer(fx: &Fx) -> (String, std::path::PathBuf, String) {
    let main = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = start(&fx.path);
    let old = gcommit(
        &ws,
        "lines.txt",
        &LINES.replace("l6\n", "l6\nmine\n"),
        "Work one",
    );
    git(&fx.path, &["update-ref", "refs/heads/main", &old]);
    run(&ws, "terra-1", &["change", "save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(fx, "sol-1", &old, "Code-Review=+2");
    git(&fx.path, &["update-ref", "refs/heads/main", &main]);
    (id, ws, old)
}

#[test]
fn save_carries_a_clear_over_the_added_stw_id_line() {
    let fx = lines_fixture();
    let (id, ws, old) = cleared_without_trailer(&fx);
    let doc = run(&ws, "terra-1", &["change", "save", &id], 0);
    let new = doc["data"]["items"][0]["changes"][0]["after"]
        .as_str()
        .unwrap();
    assert_ne!(new, old, "{doc}");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["carry"]["carried"], true,
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["carry"]["from"],
        old.as_str(),
        "{doc}"
    );
    let ps = version(&fx, &id, 1);
    assert_eq!(ps["head"], new);
    assert_eq!(ps["verdict"], "clear-carried");
    assert_eq!(ps["votes"][0]["carried_from"], version(&fx, &id, 0)["id"]);
    let meta = format!("refs/stw/review/{id}/meta");
    assert!(git(&fx.path, &["show", "-s", "--format=%B", &meta])
        .lines()
        .any(|line| line == r#"Stw-Carry-Proof: "msg-only""#));
    let check = review(&fx.path, "terra-1", &["check", &id], 0);
    assert_eq!(check["judgment"], "clear-carried");
    assert_eq!(check["head"], new);
}

#[test]
fn save_does_not_carry_a_clear_over_another_change_of_the_message() {
    let fx = lines_fixture();
    let (id, ws, old) = cleared_without_trailer(&fx);
    git(
        &ws,
        &["commit", "-q", "--amend", "-m", "Work one, reworded"],
    );
    let doc = run(&ws, "terra-1", &["change", "save", &id], 0);
    assert_ne!(
        doc["data"]["items"][0]["changes"][0]["after"],
        old.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["carry"]["carried"], false,
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["carry"]["reason"], "msg-only-unproved",
        "{doc}"
    );
    let ps = version(&fx, &id, 1);
    assert_ne!(ps["verdict"], "clear-carried");
    review(&fx.path, "terra-1", &["check", &id], 2);
}

#[test]
fn save_does_not_carry_a_clear_over_a_changed_tree() {
    let fx = lines_fixture();
    let (id, ws, old) = cleared_without_trailer(&fx);
    fs::write(ws.join("lines.txt"), LINES.replace("l6\n", "l6\nother\n")).unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "--amend", "-m", "Work one"]);
    let doc = run(&ws, "terra-1", &["change", "save", &id], 0);
    assert_ne!(
        doc["data"]["items"][0]["changes"][0]["after"],
        old.as_str(),
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["carry"]["carried"], false,
        "{doc}"
    );
    let ps = version(&fx, &id, 1);
    assert_ne!(ps["verdict"], "clear-carried");
    review(&fx.path, "terra-1", &["check", &id], 2);
}

/// `review check` and `change publish` refuse the carried CLEAR of `id` as `land --reviewed` does, and nothing is
/// sent.
fn assert_check_and_publish_refuse_the_chain(fx: &Fx, id: &str) {
    let bare = fx.path.join(".git/remote.git");
    git(&fx.path, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    fx.set_origin_url(bare.to_str().unwrap());
    let refused = review(&fx.path, "terra-1", &["check", id], 2);
    assert_eq!(refused["code"], "review-required", "{refused}");
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("FINDINGS"), "{refused}");
    let refused = run(
        &fx.path,
        "terra-1",
        &["change", "publish", id, "--branch", "topic"],
        2,
    );
    assert_eq!(refused["error"]["code"], "review-required", "{refused}");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains("FINDINGS"), "{refused}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");
}

#[test]
fn check_and_publish_follow_the_whole_chain_of_a_carried_clear() {
    let fx = lines_fixture();
    let (id, first, last, tip) = findings_in_the_middle(&fx);
    forge_skipping_carry(&fx, &id, &first, &last, &tip);
    assert_eq!(version(&fx, &id, 2)["verdict"], "clear-carried");
    assert_check_and_publish_refuse_the_chain(&fx, &id);
}

#[test]
fn a_clean_carried_clear_is_published() {
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    let first = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &first);
    let middle = report["head"].as_str().unwrap().to_owned();
    let second = advance(&fx, "upstream2", "two\n");
    let report = prepare(&fx, "terra-1", &id, &middle, &second);
    assert_carried(&fx, &id, &report, &middle, 2);
    let new = report["head"].as_str().unwrap();
    let bare = fx.path.join(".git/remote.git");
    git(&fx.path, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    fx.set_origin_url(bare.to_str().unwrap());
    run(
        &fx.path,
        "terra-1",
        &["change", "publish", &id, "--branch", "topic"],
        0,
    );
    assert_eq!(git(&bare, &["rev-parse", "topic"]), new);
}

#[test]
fn a_reviewer_who_owns_the_work_by_now_does_not_carry() {
    let fx = lines_fixture();
    let (id, _ws, old) = cleared(&fx);
    // the CLEAR was independent when it was posted; then its reviewer takes the claim over
    run(
        &fx.path,
        "sol-1",
        &["claim", &format!("change:{id}"), "--steal"],
        0,
    );
    assert_eq!(version(&fx, &id, 0)["verdict"], "clear");
    let tip = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    assert_eq!(
        report["carry"]["reason"], "reviewer-not-independent",
        "{report}"
    );
}

/// Indented lines under one flush-left line: that line is the heading of every hunk further down.
const CODE: &str =
    "alpha\n  1\n  2\n  3\n  4\n  5\n  6\n  7\n  8\n  9\n  10\n  11\n  12\n  13\n  14\n";

fn code_with(after: &[u8]) -> String {
    let mut out = CODE.to_owned();
    for line in after {
        out = out.replace(&format!("  {line}\n"), &format!("  {line}\n  mine\n"));
    }
    out
}

fn code_fixture() -> Fx {
    let fx = fixture();
    commit(&fx.path, "code.txt", CODE, "Add code");
    fx
}

/// The commits that `build` makes get a CLEAR of `sol-1`; the target then renames the heading line, which no commit
/// changes and no context holds; `rewrite` builds the commits again on it and `save --base` records them.
fn under_a_new_heading(
    build: &dyn Fn(&Path, &str) -> Vec<String>,
    rewrite: &dyn Fn(&Path, &[String], &str),
) -> (Fx, String, Value) {
    let fx = code_fixture();
    let (id, ws) = start(&fx.path);
    let commits = build(&ws, &id);
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(&fx, "sol-1", commits.last().unwrap(), "Code-Review=+2");
    let tip = advance(&fx, "code.txt", &CODE.replace("alpha\n", "beta\n"));
    git(&ws, &["checkout", "-q", "--detach", &tip]);
    rewrite(&ws, &commits, &id);
    let saved = run(&ws, "terra-1", &["change", "save", &id, "--base", &tip], 0);
    (fx, id, saved)
}

fn assert_no_carry(fx: &Fx, id: &str, saved: &Value) {
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["carried"], false,
        "{saved}"
    );
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["reason"], "range-diff-not-equal",
        "{saved}"
    );
    assert_eq!(version(fx, id, 1)["verdict"], "no-review");
    review(&fx.path, "terra-1", &["check", id], 2);
}

fn one_code_commit(ws: &Path, id: &str) -> Vec<String> {
    vec![commit(
        ws,
        "code.txt",
        &code_with(&[6]),
        &format!("Work\n\nStw-Id: {id}"),
    )]
}

/// Picks a commit again; the heading line is in no hunk of it, so there is no conflict.
fn pick(ws: &Path, commit: &str) {
    git(ws, &["cherry-pick", "--allow-empty", commit]);
}

#[test]
fn prepare_carries_a_clear_when_only_the_heading_of_a_hunk_differs() {
    let fx = code_fixture();
    let (id, ws) = start(&fx.path);
    let old = one_code_commit(&ws, &id).remove(0);
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(&fx, "sol-1", &old, "Code-Review=+2");
    let tip = advance(&fx, "code.txt", &CODE.replace("alpha\n", "beta\n"));
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    assert_eq!(report["disposition"], "rebased", "{report}");
    assert_carried(&fx, &id, &report, &old, 1);
}

#[test]
fn a_new_heading_does_not_hide_a_changed_message_author_or_white_space() {
    let same = |ws: &Path, commits: &[String], _: &str| pick(ws, &commits[0]);
    let (fx, id, saved) = under_a_new_heading(&one_code_commit, &same);
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["carry"]["carried"], true,
        "{saved}"
    );
    assert_eq!(version(&fx, &id, 1)["verdict"], "clear-carried");

    let (fx, id, saved) = under_a_new_heading(&one_code_commit, &|ws, commits, id| {
        pick(ws, &commits[0]);
        let message = format!("Work, reworded\n\nStw-Id: {id}");
        git(ws, &["commit", "-q", "--amend", "-m", &message]);
    });
    assert_no_carry(&fx, &id, &saved);

    let (fx, id, saved) = under_a_new_heading(&one_code_commit, &|ws, commits, _| {
        pick(ws, &commits[0]);
        let author = "--author=Other <other@example.test>";
        git(ws, &["commit", "-q", "--amend", "--no-edit", author]);
    });
    assert_no_carry(&fx, &id, &saved);

    let (fx, id, saved) = under_a_new_heading(&one_code_commit, &|ws, commits, _| {
        pick(ws, &commits[0]);
        let text = fs::read_to_string(ws.join("code.txt")).unwrap();
        fs::write(
            ws.join("code.txt"),
            text.replace("  mine\n", "      mine\n"),
        )
        .unwrap();
        git(ws, &["commit", "-qa", "--amend", "--no-edit"]);
    });
    assert_no_carry(&fx, &id, &saved);
}

#[test]
fn a_new_heading_does_not_hide_another_number_of_commits() {
    let (fx, id, saved) = under_a_new_heading(&one_code_commit, &|ws, commits, id| {
        pick(ws, &commits[0]);
        commit(ws, "tmp.txt", "x\n", &format!("Add\n\nStw-Id: {id}"));
        git(ws, &["rm", "-q", "tmp.txt"]);
        git(ws, &["commit", "-qm", &format!("Remove\n\nStw-Id: {id}")]);
    });
    assert_no_carry(&fx, &id, &saved);
}

#[test]
fn a_new_heading_does_not_hide_another_order_of_commits() {
    let build = |ws: &Path, id: &str| {
        let message = format!("Work\n\nStw-Id: {id}");
        let mut commits = one_code_commit(ws, id);
        commits.push(commit(ws, "two.txt", "2\n", &message));
        commits
    };
    let (fx, id, saved) = under_a_new_heading(&build, &|ws, commits, _| {
        pick(ws, &commits[1]);
        pick(ws, &commits[0]);
    });
    assert_no_carry(&fx, &id, &saved);
}

#[test]
fn equal_changed_lines_at_other_places_are_not_carried() {
    // both commits add one equal line, at two places; the rewrite adds them in the other order: the same total
    // diff, messages and changed lines, another patch id for each commit
    let build = |ws: &Path, id: &str| {
        let message = format!("Work\n\nStw-Id: {id}");
        vec![
            commit(ws, "code.txt", &code_with(&[6]), &message),
            commit(ws, "code.txt", &code_with(&[6, 14]), &message),
        ]
    };
    let (fx, id, saved) = under_a_new_heading(&build, &|ws, _, id| {
        let message = format!("Work\n\nStw-Id: {id}");
        for places in [&[14u8][..], &[6, 14]] {
            let text = code_with(places).replace("alpha\n", "beta\n");
            commit(ws, "code.txt", &text, &message);
        }
    });
    assert_no_carry(&fx, &id, &saved);
}

#[test]
fn a_new_heading_does_not_carry_a_commit_without_a_patch_id() {
    let build = |ws: &Path, id: &str| {
        let mut commits = one_code_commit(ws, id);
        let message = format!("Empty\n\nStw-Id: {id}");
        git(ws, &["commit", "-q", "--allow-empty", "-m", &message]);
        commits.push(git(ws, &["rev-parse", "HEAD"]));
        commits
    };
    let (fx, id, saved) = under_a_new_heading(&build, &|ws, commits, _| {
        pick(ws, &commits[0]);
        pick(ws, &commits[1]);
    });
    assert_no_carry(&fx, &id, &saved);
}

/// Two functions with equal bodies: a line that moves from one to the other keeps its patch ID, only the heading line
/// of the hunk says where it went.
const TWINS: &str =
    "one() {\n  z\n  a\n  b\n  c\n  d\n  e\n  f\n}\ntwo() {\n  z\n  a\n  b\n  c\n  d\n  e\n  f\n}\n";

fn twins(one: &str, two: &str) -> String {
    let (first, second) = TWINS.split_once("two").unwrap();
    format!(
        "{}two{}",
        first.replace("  c\n", one),
        second.replace("  c\n", two)
    )
}

/// A CLEAR on one commit that rewrites `  c` of `one()` to `changed`; the target then moves to `upstream`, and the
/// commit is built again as `rewritten`, a content of the file.
fn twins_rewritten(changed: &str, upstream: (&str, &str), rewritten: &str) -> (Fx, String, Value) {
    let fx = fixture();
    commit(&fx.path, "twins.txt", TWINS, "Add twins");
    let (id, ws) = start(&fx.path);
    let message = format!("Work\n\nStw-Id: {id}");
    let old = commit(&ws, "twins.txt", &twins(changed, "  c\n"), &message);
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(&fx, "sol-1", &old, "Code-Review=+2");
    let tip = advance(&fx, upstream.0, upstream.1);
    git(&ws, &["checkout", "-q", "--detach", &tip]);
    commit(&ws, "twins.txt", rewritten, &message);
    let saved = run(&ws, "terra-1", &["change", "save", &id, "--base", &tip], 0);
    (fx, id, saved)
}

#[test]
fn an_insertion_that_moved_to_equal_context_is_not_carried() {
    let added = "  c\n  mine\n";
    let (fx, id, saved) = twins_rewritten(added, ("upstream", "one\n"), &twins("  c\n", added));
    assert_no_carry(&fx, &id, &saved);
}

#[test]
fn a_change_whose_replay_conflicts_is_not_carried() {
    // the target changed the line the commit changes; the rewrite changes the equal line of the other function
    let upstream = twins("  theirs\n", "  c\n");
    let rewritten = twins("  theirs\n", "  mine\n");
    let (fx, id, saved) = twins_rewritten("  mine\n", ("twins.txt", &upstream), &rewritten);
    assert_no_carry(&fx, &id, &saved);
}

#[test]
fn a_new_heading_and_re_indented_context_away_from_the_change_are_carried() {
    let fx = code_fixture();
    let (id, ws) = start(&fx.path);
    let old = one_code_commit(&ws, &id).remove(0);
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(&fx, "sol-1", &old, "Code-Review=+2");
    let upstream = CODE.replace("alpha\n", "beta\n").replace("  4\n", "\t4\n");
    let tip = advance(&fx, "code.txt", &upstream);
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    assert_eq!(report["disposition"], "rebased", "{report}");
    assert_carried(&fx, &id, &report, &old, 1);
}

/// Three functions with equal bodies; `mine` names the function that has the added line, `tab` indents the `y` of the
/// first one.
fn triplets(name: &str, mine: Option<usize>, tab: bool) -> String {
    (0..3)
        .map(|i| {
            let y = if tab && i == 0 { "\ty" } else { "  y" };
            let added = if mine == Some(i) { "  MINE\n" } else { "" };
            format!("{name}{i}() {{\n  x\n{y}\n  s\n{added}  x\n  q\n  {{\n}}\n")
        })
        .collect()
}

#[test]
fn a_moved_insertion_that_one_diff_algorithm_would_replay_is_not_carried() {
    let fx = fixture();
    commit(&fx.path, "fns.txt", &triplets("fn", None, false), "Add fns");
    let (id, ws) = start(&fx.path);
    let message = format!("Work\n\nStw-Id: {id}");
    let old = commit(&ws, "fns.txt", &triplets("fn", Some(0), false), &message);
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    vote(&fx, "sol-1", &old, "Code-Review=+2");
    let tip = advance(&fx, "fns.txt", &triplets("gn", None, true));
    git(&ws, &["checkout", "-q", "--detach", &tip]);
    commit(&ws, "fns.txt", &triplets("gn", Some(1), true), &message);
    let saved = run(&ws, "terra-1", &["change", "save", &id, "--base", &tip], 0);
    assert_no_carry(&fx, &id, &saved);
}

#[test]
fn a_moved_insertion_in_a_file_that_the_target_changed_is_not_carried() {
    // the merge of the old commit is clean: only its content says that the line is somewhere else
    let added = "  c\n  mine\n";
    let upstream = TWINS.replace("two() {", "three() {");
    let rewritten = twins("  c\n", added).replace("two() {", "three() {");
    let (fx, id, saved) = twins_rewritten(added, ("twins.txt", &upstream), &rewritten);
    assert_no_carry(&fx, &id, &saved);
}

#[test]
fn change_inspect_carried_clear_is_the_baseline_after_rebase_and_more_work() {
    let fx = lines_fixture();
    let (id, ws, old) = cleared(&fx);
    let tip = advance(&fx, "upstream", "unrelated\n");
    let report = prepare(&fx, "terra-1", &id, &old, &tip);
    assert_carried(&fx, &id, &report, &old, 1);
    let args = ["diff", &id, "--since-review"];
    assert_eq!(change(&fx.path, &args, 0)["diff"], "");
    commit(&ws, "more.txt", "extra\n", "Further work");
    run(&ws, "terra-1", &["change", "save", &id], 0);
    let delta = change(&fx.path, &args, 0);
    assert_eq!(delta["from"], report["head"]);
    let patch = delta["diff"].as_str().unwrap();
    assert!(
        patch.contains("+extra") && !patch.contains("upstream"),
        "{patch}"
    );
}

#[test]
fn a_clear_carries_from_the_previous_live_patch_set_across_a_number_gap() {
    let fx = lines_fixture();
    let (id, ws, first) = cleared(&fx);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    let second = commit(&ws, "other", "other\n", "Other work");
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["repair", &id, "--discard-head", &second], 0);
    let target = advance(&fx, "upstream", "one\n");
    let report = prepare(&fx, "terra-1", &id, &first, &target);
    let discarded = version(&fx, &id, 1);
    assert_eq!(discarded["head"], second);
    assert_eq!(discarded["discarded"], true);
    assert_eq!(version(&fx, &id, 0)["head"], first);
    assert_carried(&fx, &id, &report, &first, 2);
    assert_eq!(version(&fx, &id, 2)["number"], 3);
}

#[test]
fn older_carry_compares_its_own_predecessor() {
    let fx = lines_fixture();
    let (id, ws, first) = cleared(&fx);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let tip = advance(&fx, "upstream", "one\n");
    git(&ws, &["rebase", "-q", "--onto", &tip, &base]);
    run(&ws, "sol-1", &["change", "save", &id], 0);
    commit(&ws, "third", "third\n", "Third");
    change(&ws, &["save", &id], 0);
    let carry = &version(&fx, &id, 1)["carry"];
    assert_eq!(carry["possible"], true, "{carry}");
    let source = version(&fx, &id, 0);
    assert_eq!(source["head"], first);
    assert_eq!(carry["from"], source["id"]);
}
#[test]
fn withdrawn_request_leaves_an_open_change_not_requested() {
    let fx = lines_fixture();
    let (id, _, _) = cleared(&fx);
    review(&fx.path, "terra-1", &["abandon", &id], 0);
    let row = &review(&fx.path, "terra-1", &["status", &id], 0)["data"]["items"][0];
    assert_eq!(row["phase"], "not-requested");
}

#[test]
fn shared_change_carries_the_independent_vote_and_request() {
    let fx = lines_fixture();
    let (id, _, head) = cleared(&fx);
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(status["schema_version"], 5);
    assert_eq!(status["outcome"], "listed");
    let change = &status["data"]["items"][0];
    assert_eq!(change["id"], id);
    assert_eq!(change["review"]["code_review"], 2);
    let ps = &change["patch_sets"][0];
    assert_eq!(ps["head"], head);
    assert_eq!(ps["request"]["by"], "terra-1");
    assert_eq!(ps["votes"][0]["independent"], true);
    assert_eq!(ps["votes"][0]["by"], "sol-1");
    assert_eq!(change["phase"], "ready-to-land");
    let inbox = review(&fx.path, "terra-1", &["inbox"], 0);
    assert_eq!(inbox["schema_version"], 5);
    assert_eq!(inbox["data"]["items"][0]["patch_set"], ps["id"]);
}

#[test]
fn shared_change_links_a_carried_vote_to_its_reviewer() {
    let fx = lines_fixture();
    let (id, _, original) = cleared(&fx);
    let next = advance(&fx, "new", "next");
    let report = prepare(&fx, "terra-1", &id, &original, &next);
    assert_eq!(report["carry"]["carried"], true);
    let doc = review(&fx.path, "terra-1", &["status", "--all"], 0);
    let items = doc["data"]["items"].as_array().unwrap();
    let row = items.iter().find(|row| row["id"] == id).unwrap();
    let patch_sets = &row["patch_sets"];
    let former = &patch_sets[0]["votes"][0];
    let carried = &patch_sets[1]["votes"][0];
    assert_eq!(carried["by"], former["by"]);
    assert_eq!(carried["model"], former["model"]);
    assert_eq!(carried["independent"], true);
    assert_eq!(carried["carried_from"], patch_sets[0]["id"]);
}
