//! A change on top of another one: `prepare`, `land` and `rebase` take only its own commits, and never land it
//! before the open change below.
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::change::{commit, git, json as change, start};
use super::local_review_autocarry::{advance, lines_fixture, review, run, vote, LINES, TARGET};
use crate::common::Fx;

/// A saved change above `base` with one commit that adds `file`.
fn above(fx: &Fx, base: &str, file: &str) -> (String, PathBuf, String) {
    let done = change(&fx.path, &["start", "--name", file, "--base", base], 0);
    let id = done["change"]["id"].as_str().unwrap().to_string();
    let ws = PathBuf::from(done["change"]["worktree"].as_str().unwrap());
    let head = commit(&ws, file, &format!("{file}\n"), file);
    change(&ws, &["save", &id], 0);
    (id, ws, head)
}

fn below(fx: &Fx, file: &str) -> (String, PathBuf, String) {
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, file, &format!("{file}\n"), file);
    change(&ws, &["save", &id], 0);
    (id, ws, head)
}

/// The review found something: the commit is amended, saved and landed on `into` after the target moved.
fn correct_and_land(fx: &Fx, id: &str, ws: &Path, file: &str, into: &str) -> String {
    std::fs::write(ws.join(file), format!("{file}, corrected\n")).unwrap();
    git(ws, &["commit", "-qa", "--amend", "--no-edit"]);
    change(ws, &["save", id], 0);
    change(&fx.path, &["land", id, "--into", into], 0);
    git(&fx.path, &["rev-parse", into])
}

fn prepare(fx: &Fx, id: &str, head: &str, into: &str, exit: i32) -> Value {
    let target = git(&fx.path, &["rev-parse", into]);
    run(
        &fx.path,
        "terra-1",
        &[
            "change",
            "prepare",
            id,
            "--into",
            into,
            "--expect-head",
            head,
            "--expect-target",
            &target,
        ],
        exit,
    )
}

fn subjects(fx: &Fx, range: &str) -> String {
    git(&fx.path, &["log", "--reverse", "--format=%s", range])
}

fn patch_id(fx: &Fx, commit: &str) -> String {
    let patch = git(&fx.path, &["show", "--format=", commit]);
    let file = fx.path.join(".git/patch");
    std::fs::write(&file, format!("{patch}\n")).unwrap();
    let out = std::process::Command::new("git")
        .args(["patch-id", "--stable"])
        .stdin(std::fs::File::open(file).unwrap())
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()[..40].to_string()
}

fn refused(report: &Value, part: &str) {
    assert_eq!(report["error"]["code"], "base-not-landed", "{report}");
    let message = report["error"]["message"].as_str().unwrap();
    assert!(message.contains(part), "{message}");
}

#[test]
fn prepare_takes_only_its_own_commits_after_a_corrected_change_below_landed_and_carries_the_clear()
{
    let fx = lines_fixture();
    advance(&fx, "start", "start\n");
    let (lower, lower_ws, lower_head) = below(&fx, "lower");
    let (upper, upper_ws, _) = above(&fx, &lower_head, "upper");
    let edited = LINES.replace("l6\n", "l6\nmine\n");
    let head = commit(&upper_ws, "lines.txt", &edited, "More work");
    change(&upper_ws, &["save", &upper], 0);
    review(&fx.path, "terra-1", &["start", &upper], 0);
    vote(&fx, "sol-1", &head, "Code-Review=+2");
    let before = [patch_id(&fx, &format!("{head}~1")), patch_id(&fx, &head)];
    advance(&fx, "upstream", "one\n");
    let tip = correct_and_land(&fx, &lower, &lower_ws, "lower", TARGET);

    let report = prepare(&fx, &upper, &head, TARGET, 0);
    assert_eq!(report["disposition"], "rebased", "{report}");
    assert_eq!(report["commits"].as_array().unwrap().len(), 2, "{report}");
    let new = report["head"].as_str().unwrap();
    assert_eq!(git(&fx.path, &["rev-parse", &format!("{new}~2")]), tip);
    assert_eq!(subjects(&fx, &format!("{tip}..{new}")), "upper\nMore work");
    assert_eq!(
        [patch_id(&fx, &format!("{new}~1")), patch_id(&fx, new)],
        before
    );
    assert_eq!(report["carry"]["carried"], true, "{report}");
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &upper], 0)["judgment"],
        "clear-carried"
    );
    change(&fx.path, &["land", &upper, "--into", TARGET], 0);
    assert_eq!(
        git(&fx.path, &["show", &format!("{TARGET}:lower")]),
        "lower, corrected"
    );
}

#[test]
fn two_levels_land_from_the_bottom() {
    let fx = lines_fixture();
    advance(&fx, "start", "start\n");
    let (a, a_ws, a_head) = below(&fx, "x1");
    let (b, _, b_head) = above(&fx, &a_head, "x2");
    let (c, c_ws, c_head) = above(&fx, &b_head, "x3");
    advance(&fx, "upstream", "one\n");
    correct_and_land(&fx, &a, &a_ws, "x1", TARGET);

    for report in [
        change(&fx.path, &["land", &c, "--into", TARGET], 1),
        change(&fx.path, &["rebase", &c, "--onto", "staging"], 1),
        change(
            &fx.path,
            &["rebase", &c, "--onto", "staging", "--dry-run"],
            1,
        ),
        prepare(&fx, &c, &c_head, TARGET, 1),
    ] {
        refused(&report, &format!("Land {b} first"));
    }
    assert_eq!(git(&c_ws, &["rev-parse", "HEAD"]), c_head);

    let report = prepare(&fx, &b, &b_head, TARGET, 0);
    assert_eq!(report["commits"].as_array().unwrap().len(), 1, "{report}");
    change(&fx.path, &["land", &b, "--into", TARGET], 0);
    let plan = change(&fx.path, &["land", &c, "--into", TARGET, "--dry-run"], 0);
    assert_eq!(plan["commits"].as_array().unwrap().len(), 1, "{plan}");
    assert_eq!(git(&c_ws, &["rev-parse", "HEAD"]), c_head);
    let done = change(&fx.path, &["land", &c, "--into", TARGET], 0);
    assert_eq!(done["commits"].as_array().unwrap().len(), 1, "{done}");
    assert_eq!(
        subjects(&fx, &format!("{TARGET}~3..{TARGET}")),
        "x1\nx2\nx3"
    );
}

#[test]
fn a_fast_forward_never_brings_an_open_change_along() {
    let fx = lines_fixture();
    let (lower, _, lower_head) = below(&fx, "lower");
    let (upper, _, upper_head) = above(&fx, &lower_head, "upper");
    let main = git(&fx.path, &["rev-parse", "main"]);
    git(&fx.path, &["branch", "-f", "staging", &main]);
    for report in [
        change(&fx.path, &["land", &upper], 1),
        change(&fx.path, &["land", &upper, "--dry-run"], 1),
        prepare(&fx, &upper, &upper_head, TARGET, 1),
    ] {
        refused(&report, &format!("Land {lower} first"));
    }
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), main);
    change(&fx.path, &["land", &lower], 0);
    change(&fx.path, &["land", &upper], 0);
}

#[test]
fn a_change_below_that_landed_elsewhere_is_not_left_out() {
    let fx = lines_fixture();
    advance(&fx, "start", "start\n");
    let (lower, lower_ws, lower_head) = below(&fx, "lower");
    let (upper, upper_ws, upper_head) = above(&fx, &lower_head, "upper");
    advance(&fx, "upstream", "one\n");
    correct_and_land(&fx, &lower, &lower_ws, "lower", TARGET);
    commit(&fx.path, "other", "other\n", "On main");
    let report = change(&fx.path, &["rebase", &upper, "--onto", "main"], 1);
    refused(&report, &format!("{lower}, which landed, but not on main"));
    refused(
        &prepare(&fx, &upper, &upper_head, "refs/heads/main", 1),
        "not on main",
    );
    assert_eq!(git(&upper_ws, &["rev-parse", "HEAD"]), upper_head);
    change(&fx.path, &["rebase", &upper, "--onto", "staging"], 0);
}

#[test]
fn a_change_below_that_landed_as_one_squashed_commit_is_left_out() {
    let fx = lines_fixture();
    let (lower, lower_ws) = start(&fx.path);
    commit(&lower_ws, "one", "one\n", "one");
    let lower_head = commit(&lower_ws, "two", "two\n", "two");
    change(&lower_ws, &["save", &lower], 0);
    let (upper, _, _) = above(&fx, &lower_head, "upper");
    git(&fx.path, &["merge", "-q", "--squash", &lower_head]);
    git(&fx.path, &["commit", "-qm", "Both, squashed"]);
    change(&fx.path, &["land", &lower], 0);
    let tip = git(&fx.path, &["rev-parse", "main"]);
    let done = change(&fx.path, &["land", &upper], 0);
    assert_eq!(done["commits"].as_array().unwrap().len(), 1, "{done}");
    assert_eq!(git(&fx.path, &["rev-parse", "main~1"]), tip);
}

#[test]
fn what_no_change_lists_is_never_dropped() {
    let fx = lines_fixture();
    git(&fx.path, &["checkout", "-q", "-b", "side"]);
    let side = commit(
        &fx.path,
        "side",
        "side\n",
        "On a branch\n\nStw-Id: ZZZZZZZZZZZZ",
    );
    git(&fx.path, &["checkout", "-q", "main"]);
    let (upper, ws, head) = above(&fx, &side, "upper");
    commit(&fx.path, "other", "other\n", "On main");
    let main = git(&fx.path, &["rev-parse", "main"]);
    for report in [
        change(&fx.path, &["land", &upper], 1),
        change(&fx.path, &["rebase", &upper], 1),
        prepare(&fx, &upper, &head, "refs/heads/main", 1),
    ] {
        refused(&report, "would drop what is below them");
    }
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), main);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}
