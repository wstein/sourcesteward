//! A change on top of another one: `prepare`, `land` and `rebase` take only its own commits, and never land it
//! before the open change below.
use super::change::{retarget, start_on};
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

fn below_on(fx: &Fx, file: &str) -> (String, PathBuf, String) {
    let (id, ws, head) = below(fx, file);
    retarget(&fx.path, &id, TARGET);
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
    let (lower, lower_ws, lower_head) = below_on(&fx, "lower");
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
    let (a, a_ws, a_head) = below_on(&fx, "x1");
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
    assert_eq!(
        plan["data"]["items"][0]["changes"][0]["commits"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{plan}"
    );
    assert_eq!(git(&c_ws, &["rev-parse", "HEAD"]), c_head);
    let done = change(&fx.path, &["land", &c, "--into", TARGET], 0);
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["commits"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{done}"
    );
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
    let (lower, lower_ws, lower_head) = below_on(&fx, "lower");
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
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["commits"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "{done}"
    );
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

/// What a lower change is when the work above it moves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Open,
    Abandoned,
    Elsewhere,
    Partial,
    Reopened,
    Unreadable,
    NoChange,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Below,
    TwoDeeper,
    Between,
}

/// Work `upper` that holds a commit of a lower part in `state`, a target `near` that the work descends from and a
/// target `far` that has moved on. Neither has all of the lower part.
struct Case {
    fx: Fx,
    upper: String,
    head: String,
    /// What a refusal names.
    named: Option<String>,
}

fn has(fx: &Fx, ws: &Path, file: &str) -> String {
    commit(ws, file, &format!("{file}\n"), file);
    git(&fx.path, &["rev-parse", "--verify", "HEAD"]);
    git(ws, &["rev-parse", "HEAD"])
}

fn case(state: State, place: Place) -> Case {
    let fx = lines_fixture();
    let main = git(&fx.path, &["rev-parse", "main"]);
    // between the own commits: the upper work starts with one of its own, the lower part lies on it
    let (first, first_ws, under) = match place {
        Place::Between => {
            let (id, ws) = start(&fx.path);
            let z1 = has(&fx, &ws, "z1");
            (Some(id), Some(ws), z1)
        }
        _ => (None, None, main.clone()),
    };
    // the lower part: one commit, or two of which only the first reaches the targets
    let (lower, mut top, reached) = if state == State::NoChange {
        git(&fx.path, &["checkout", "-q", "-b", "colleague", &under]);
        let y = has(&fx, &fx.path, "y1");
        git(&fx.path, &["checkout", "-q", "main"]);
        (None, y, under.clone())
    } else {
        let done = change(&fx.path, &["start", "--name", "low", "--base", &under], 0);
        let id = done["change"]["id"].as_str().unwrap().to_string();
        let ws = PathBuf::from(done["change"]["worktree"].as_str().unwrap());
        let y1 = has(&fx, &ws, "y1");
        let y2 = (state == State::Partial).then(|| has(&fx, &ws, "y2"));
        change(&ws, &["save", &id], 0);
        let top = y2.unwrap_or_else(|| y1.clone());
        let reached = if state == State::Partial {
            y1.clone()
        } else {
            under.clone()
        };
        (Some(id), top, reached)
    };
    let mut named = lower.clone();
    if place == Place::TwoDeeper {
        // an open change in between: the nearest one is named
        let done = change(&fx.path, &["start", "--name", "middle", "--base", &top], 0);
        let id = done["change"]["id"].as_str().unwrap().to_string();
        let ws = PathBuf::from(done["change"]["worktree"].as_str().unwrap());
        top = has(&fx, &ws, "m1");
        change(&ws, &["save", &id], 0);
        named = Some(id);
    }
    let (upper, head) = match (first, first_ws) {
        (Some(id), Some(ws)) => {
            git(&ws, &["reset", "-q", "--hard", &top]);
            let z2 = has(&fx, &ws, "z2");
            change(&ws, &["save", &id], 0);
            (id, z2)
        }
        _ => {
            let (id, ws, _) = above(&fx, &top, "upper");
            (id, git(&ws, &["rev-parse", "HEAD"]))
        }
    };
    if let Some(id) = &lower {
        match state {
            State::Abandoned => {
                change(&fx.path, &["abandon", id], 0);
            }
            State::Elsewhere | State::Partial | State::Reopened => {
                // lands on a line that main does not get: main stands in for it, then goes back
                let main = git(&fx.path, &["rev-parse", "main"]);
                git(&fx.path, &["checkout", "-q", "--detach"]);
                git(&fx.path, &["branch", "-f", "main", &under]);
                change(&fx.path, &["land", id], 0);
                git(&fx.path, &["branch", "release", "main"]);
                git(&fx.path, &["branch", "-f", "main", &main]);
                git(&fx.path, &["checkout", "-q", "main"]);
                if state == State::Reopened {
                    change(&fx.path, &["reopen", id], 0);
                }
            }
            State::Unreadable => {
                let file = fx.path.join(".git/broken");
                std::fs::write(&file, "not a record").unwrap();
                let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
                let meta = format!("refs/stw/changes/{id}/meta");
                git(&fx.path, &["update-ref", &meta, &blob]);
            }
            State::Open | State::NoChange => {}
        }
    }
    if (state, place) == (State::NoChange, Place::Between) {
        // the commit of no change really lies between the own ones of the saved head, without a line
        let saved = format!("refs/stw/changes/{upper}/head^");
        assert_eq!(git(&fx.path, &["rev-parse", &saved]), top, "{head}");
        let below = git(
            &fx.path,
            &["log", "-1", "--format=%s|%(trailers:key=Stw-Id)", &saved],
        );
        assert_eq!(below, "y1|");
    }
    git(&fx.path, &["branch", "near", &reached]);
    let tree = git(&fx.path, &["rev-parse", &format!("{reached}^{{tree}}")]);
    let far = git(
        &fx.path,
        &["commit-tree", &tree, "-p", &reached, "-m", "far"],
    );
    git(&fx.path, &["branch", "far", &far]);
    Case {
        fx,
        upper,
        head,
        named,
    }
}

#[test]
fn nothing_below_or_between_reaches_a_target_that_did_not_get_it() {
    use State::*;
    for place in [Place::Below, Place::TwoDeeper, Place::Between] {
        for state in [
            Open, Abandoned, Elsewhere, Partial, Reopened, Unreadable, NoChange,
        ] {
            let t = case(state, place);
            let (fx, upper) = (&t.fx, t.upper.as_str());
            let tips = || {
                git(
                    &fx.path,
                    &["for-each-ref", "refs/heads/near", "refs/heads/far"],
                )
            };
            let before = tips();
            let what = format!("{state:?} {place:?}");
            // a fast-forward may bring what no change holds; a replay may not leave it out
            let ff_passes = state == NoChange && place != Place::TwoDeeper;
            let replay_passes = state == NoChange && place == Place::Between;
            let check = |op: &str, passes: bool, report: &Value| {
                if passes {
                    assert!(report["error"].is_null(), "{what} {op}: {report}");
                } else {
                    // a commit of a closed change between the own ones is already refused for its line
                    let code = &report["error"]["code"];
                    assert!(
                        code == "base-not-landed"
                            || place == Place::Between && code == "foreign-change-trailer",
                        "{what} {op}: {report}"
                    );
                    if let Some(named) = &t.named {
                        let message = report["error"]["message"].as_str().unwrap();
                        assert!(message.contains(named.as_str()), "{what} {op}: {message}");
                    }
                }
            };
            let exit = |passes: bool| i32::from(!passes);
            // the Change targets main: the check moves main to each line in turn
            let main = git(&fx.path, &["rev-parse", "main"]);
            git(&fx.path, &["checkout", "-q", "--detach"]);
            git(&fx.path, &["config", "stw.durableBranches", "far"]);
            git(&fx.path, &["branch", "-f", "main", "near"]);
            let ff = change(&fx.path, &["land", upper, "--dry-run"], exit(ff_passes));
            check("ff", ff_passes, &ff);
            git(&fx.path, &["branch", "-f", "main", "far"]);
            let land = change(&fx.path, &["land", upper, "--dry-run"], exit(replay_passes));
            git(&fx.path, &["branch", "-f", "main", &main]);
            check("land", replay_passes, &land);
            let rebase = change(
                &fx.path,
                &["rebase", upper, "--onto", "far", "--dry-run"],
                exit(replay_passes),
            );
            check("rebase", replay_passes, &rebase);
            let prepared = prepare(fx, upper, &t.head, "refs/heads/far", exit(replay_passes));
            check("prepare", replay_passes, &prepared);
            assert_eq!(tips(), before, "{what}");
        }
    }
}

#[test]
fn what_no_change_holds_comes_along_with_a_fast_forward_and_is_counted() {
    let fx = lines_fixture();
    git(&fx.path, &["checkout", "-q", "-b", "colleague"]);
    let theirs = has(&fx, &fx.path, "theirs");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (upper, _, _) = above(&fx, &theirs, "upper");
    let done = change(&fx.path, &["land", &upper], 0);
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["unowned_commits"], 1,
        "{done}"
    );
}

#[test]
fn a_line_that_names_a_landed_change_proves_no_landing() {
    let fx = lines_fixture();
    let (lower, _, _) = below(&fx, "lower");
    change(&fx.path, &["land", &lower], 0);
    git(&fx.path, &["checkout", "-q", "-b", "colleague"]);
    let message = format!("copied\n\nStw-Id: {lower}");
    let copied = commit(&fx.path, "copied", "copied\n", &message);
    git(&fx.path, &["checkout", "-q", "main"]);
    let (upper, _, _) = above(&fx, &copied, "upper");
    let main = git(&fx.path, &["rev-parse", "main"]);
    refused(&change(&fx.path, &["land", &upper], 1), "no record says");
    commit(&fx.path, "other", "other\n", "On main");
    refused(&change(&fx.path, &["land", &upper], 1), "no record says");
    assert_eq!(git(&fx.path, &["rev-parse", "main~1"]), main);
}

#[test]
fn only_the_last_landing_of_the_change_below_counts() {
    let fx = lines_fixture();
    let (lower, lower_ws) = start_on(&fx.path, "release");
    let k1 = has(&fx, &lower_ws, "k1");
    change(&lower_ws, &["save", &lower], 0);
    change(&fx.path, &["land", &lower], 0);
    change(&fx.path, &["reopen", &lower], 0);
    let ws = change(&fx.path, &["show", &lower], 0)["data"]["change"]["worktree"]["path"]
        .as_str()
        .map(|path| fx.path.join(path))
        .unwrap_or(lower_ws);
    let k3 = has(&fx, &ws, "k3");
    change(&ws, &["save", &lower], 0);
    git(&fx.path, &["branch", "-f", "release", &k1]);
    change(&fx.path, &["land", &lower, "--into", "release"], 0);
    let (upper, _, _) = above(&fx, &k3, "upper");
    commit(&fx.path, "other", "other\n", "On main");
    for args in [
        vec!["land", &upper],
        vec!["land", &upper, "--dry-run"],
        vec!["rebase", &upper, "--onto", "main"],
    ] {
        refused(&change(&fx.path, &args, 1), "which landed, but not on main");
    }
}

#[test]
fn an_abandoned_change_below_is_named_and_reopening_it_leads_on() {
    let fx = lines_fixture();
    let (lower, _, lower_head) = below(&fx, "lower");
    let (upper, _, _) = above(&fx, &lower_head, "upper");
    change(&fx.path, &["abandon", &lower], 0);
    let report = change(&fx.path, &["land", &upper], 1);
    refused(&report, &format!("{lower}, which was abandoned"));
    assert_eq!(
        report["error"]["next"][0]["command"],
        format!("stw change reopen {lower}"),
        "{report}"
    );
    change(&fx.path, &["reopen", &lower], 0);
    change(&fx.path, &["land", &lower], 0);
    change(&fx.path, &["land", &upper], 0);
}

#[test]
fn a_correction_that_removes_a_commit_below_is_told_above() {
    let fx = lines_fixture();
    advance(&fx, "start", "start\n");
    let (lower, lower_ws) = start_on(&fx.path, TARGET);
    has(&fx, &lower_ws, "kept");
    let top = has(&fx, &lower_ws, "gone");
    change(&lower_ws, &["save", &lower], 0);
    let (upper, _, upper_head) = above(&fx, &top, "upper");
    git(&lower_ws, &["reset", "-q", "--soft", "HEAD~1"]);
    git(&lower_ws, &["rm", "-qf", "gone"]);
    // a changed file: else the amend can give the very commit that was there before
    std::fs::write(lower_ws.join("kept"), "kept, without gone\n").unwrap();
    git(&lower_ws, &["add", "kept"]);
    git(&lower_ws, &["commit", "-q", "--amend", "--no-edit"]);
    change(&lower_ws, &["save", &lower], 0);
    advance(&fx, "upstream", "one\n");
    change(&fx.path, &["land", &lower, "--into", TARGET], 0);
    let report = prepare(&fx, &upper, &upper_head, TARGET, 0);
    assert_eq!(report["left_out"], serde_json::json!([lower]), "{report}");
}

#[test]
fn a_commit_that_the_landed_change_took_back_does_not_come_along() {
    let fx = lines_fixture();
    let (lower, lower_ws) = start(&fx.path);
    has(&fx, &lower_ws, "k1");
    change(&lower_ws, &["save", &lower], 0);
    change(&fx.path, &["land", &lower], 0);
    change(&fx.path, &["reopen", &lower], 0);
    let ws = change(&fx.path, &["show", &lower], 0)["data"]["change"]["worktree"]["path"]
        .as_str()
        .map(|path| fx.path.join(path))
        .unwrap_or(lower_ws);
    let k2 = has(&fx, &ws, "k2");
    change(&ws, &["save", &lower], 0);
    let (upper, _, _) = above(&fx, &k2, "upper");
    run(&ws, "terra-1", &["undo"], 0);
    change(&fx.path, &["land", &lower], 0);
    let main = git(&fx.path, &["rev-parse", "main"]);
    for args in [vec!["land", &upper], vec!["land", &upper, "--dry-run"]] {
        let report = change(&fx.path, &args, 1);
        refused(
            &report,
            &format!("{lower}, which landed on main without it"),
        );
    }
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), main);
}

#[test]
fn an_unreadable_record_holds_back_a_commit_that_no_change_names() {
    let fx = lines_fixture();
    let (broken, _, _) = below(&fx, "broken");
    let file = fx.path.join(".git/broken");
    std::fs::write(&file, "not a record").unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    let meta = format!("refs/stw/changes/{broken}/meta");
    git(&fx.path, &["update-ref", &meta, &blob]);
    git(&fx.path, &["checkout", "-q", "-b", "colleague"]);
    let theirs = has(&fx, &fx.path, "theirs");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (upper, _, _) = above(&fx, &theirs, "upper");
    let report = change(&fx.path, &["land", &upper], 1);
    refused(&report, &format!("the record of {broken} cannot be read"));
}

#[test]
fn an_own_commit_without_a_line_is_not_counted_as_foreign() {
    let fx = lines_fixture();
    let (id, ws) = start(&fx.path);
    has(&fx, &ws, "z1");
    // made on another branch, so `save` leaves its message alone
    let z1 = git(&ws, &["rev-parse", "HEAD"]);
    git(&fx.path, &["checkout", "-q", "-b", "colleague", &z1]);
    let plain = has(&fx, &fx.path, "plain");
    git(&fx.path, &["checkout", "-q", "main"]);
    git(&ws, &["reset", "-q", "--hard", &plain]);
    has(&fx, &ws, "z2");
    change(&ws, &["save", &id], 0);
    let below = git(
        &ws,
        &["log", "-1", "--format=%s|%(trailers:key=Stw-Id)", "HEAD^"],
    );
    assert_eq!(below, "plain|");
    let report = change(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(
        report["data"]["items"][0]["changes"][0]["unowned_commits"], 0,
        "{report}"
    );
}

#[test]
fn the_advice_for_a_commit_of_no_change_below_leads_on() {
    let fx = lines_fixture();
    git(&fx.path, &["checkout", "-q", "-b", "colleague"]);
    let theirs = has(&fx, &fx.path, "theirs");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (upper, ws, _) = above(&fx, &theirs, "upper");
    commit(&fx.path, "other", "other\n", "On main");
    let report = change(&fx.path, &["land", &upper], 1);
    let next = report["error"]["next"][0]["command"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(next, format!("git rebase --onto main {theirs}"), "{report}");
    git(&ws, &["rebase", "-q", "--onto", "main", &theirs]);
    change(&ws, &["save", &upper, "--base", "main"], 0);
    change(&fx.path, &["land", &upper], 0);
    assert_eq!(subjects(&fx, "main~2..main"), "On main\nupper");
}

#[test]
fn restack_moves_both_sides_of_the_named_change_and_one_undo_restores_all_three() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "middle");
    let (c, c_ws, third) = above(&fx, &second, "upper");
    let target = commit(&fx.path, "new-target", "target\n", "Upstream");
    let original = [&a_ws, &b_ws, &c_ws].map(|ws| git(ws, &["rev-parse", "HEAD"]));
    let preview = change(&fx.path, &["restack", &b, "--dry-run"], 0);
    assert_eq!(preview["moves"][0]["old"], first, "{preview}");
    assert_eq!(preview["moves"][2]["old"], third);
    assert!(preview["moves"][1]["new"].is_string());
    assert_eq!(
        preview["next"][0]["command"],
        format!("stw change restack {b}")
    );
    assert_eq!(preview["stack"], serde_json::json!([a, b, c]), "{preview}");
    assert_eq!(
        original,
        [&a_ws, &b_ws, &c_ws].map(|ws| git(ws, &["rev-parse", "HEAD"]))
    );
    let done = change(&fx.path, &["restack", &b], 0);
    assert_eq!(done["stack"], preview["stack"], "{done}");
    let mut parent = target;
    for (name, ws) in [(&a, &a_ws), (&b, &b_ws), (&c, &c_ws)] {
        let meta = git(
            &fx.path,
            &["show", &format!("refs/stw/changes/{name}/meta")],
        );
        let record: Value = serde_json::from_str(&meta).unwrap();
        let edge = record["facts"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|fact| fact["k"] == "edge")
            .unwrap();
        assert_eq!(edge["operation"], done["operation"]);
        assert_eq!(edge["command"], "restack");
        assert_eq!(edge["base"], parent);
        assert_eq!(git(ws, &["rev-parse", "HEAD^"]), parent);
        parent = git(ws, &["rev-parse", "HEAD"]);
        assert_eq!(
            git(
                &fx.path,
                &["rev-parse", &format!("refs/stw/changes/{name}/head")]
            ),
            parent
        );
        assert_eq!(git(ws, &["status", "--porcelain"]), "");
    }
    assert_eq!(
        std::fs::read_to_string(c_ws.join("new-target")).unwrap(),
        "target\n"
    );
    let undone = run(
        &fx.path,
        "terra-1",
        &["undo", done["operation"].as_str().unwrap()],
        0,
    );
    for name in [&a, &b, &c] {
        let meta = git(
            &fx.path,
            &["show", &format!("refs/stw/changes/{name}/meta")],
        );
        let record: Value = serde_json::from_str(&meta).unwrap();
        let edge = record["facts"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .find(|fact| fact["k"] == "edge")
            .unwrap();
        assert_eq!(edge["command"], "undo");
        assert!(edge["operation"].is_string());
        assert_eq!(edge["operation"], undone["operation"], "{undone}");
    }
    for (ws, old) in [(&a_ws, first), (&b_ws, second), (&c_ws, third)] {
        assert_eq!(
            git(ws, &["rev-parse", "HEAD^{tree}"]),
            git(ws, &["rev-parse", &format!("{old}^{{tree}}")])
        );
        assert!(!ws.join("new-target").exists());
    }
}

#[test]
fn restack_autostash_moves_an_empty_follower_without_absorbing_its_local_files() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let started = change(
        &fx.path,
        &["start", "--name", "follower", "--base", &first],
        0,
    );
    let b = started["change"]["id"].as_str().unwrap();
    let ws = PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), first);
    std::fs::write(ws.join("lower"), "index edit\n").unwrap();
    git(&ws, &["add", "lower"]);
    std::fs::write(ws.join("lower"), "worktree edit\n").unwrap();
    std::fs::write(ws.join("new"), "staged file\n").unwrap();
    git(&ws, &["add", "new"]);
    std::fs::write(ws.join("loose"), "untracked file\n").unwrap();
    let dirty = git(&ws, &["status", "--porcelain"]);
    let advance = commit(&fx.path, "new-target", "target\n", "Upstream");
    let before = git(
        &fx.path,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    change(&fx.path, &["restack", b, "--no-autostash"], 1);
    change(&fx.path, &["restack", b, "--autostash", "--dry-run"], 0);
    assert_eq!(
        git(
            &fx.path,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        before
    );
    assert_eq!(git(&ws, &["status", "--porcelain"]), dirty);
    let moved = change(&fx.path, &["restack", &a, "--autostash"], 0);
    let lower = git(&a_ws, &["rev-parse", "HEAD"]);
    assert_ne!(lower, first);
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD^"]), advance);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), lower);
    assert_eq!(git(&ws, &["show", ":lower"]), "index edit");
    assert_eq!(git(&ws, &["show", ":new"]), "staged file");
    assert_eq!(
        std::fs::read_to_string(ws.join("lower")).unwrap(),
        "worktree edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("loose")).unwrap(),
        "untracked file\n"
    );
    assert_eq!(git(&ws, &["status", "--porcelain"]), dirty);
    assert_eq!(git(&ws, &["show", "HEAD:lower"]), "lower");
    assert_eq!(git(&ws, &["stash", "list"]), "");
    assert_eq!(git(&ws, &["for-each-ref", "refs/stw/autostash/"]), "");
    // Undo also moves the empty follower. Check and pin both worktrees.
    let op = moved["operation"].as_str().unwrap();
    run(&fx.path, "terra-1", &["undo", op], 1);
    assert_eq!(git(&ws, &["status", "--porcelain"]), dirty);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), lower);
    std::fs::write(a_ws.join("lower"), "lower edit\n").unwrap();
    let undone = run(&fx.path, "terra-1", &["undo", op, "--autostash"], 0);
    assert_eq!(
        undone["data"]["items"][0]["autostash"]
            .as_array()
            .unwrap()
            .len(),
        2,
        "{undone}"
    );
    assert_eq!(git(&ws, &["status", "--porcelain"]), dirty);
    assert_eq!(git(&ws, &["show", ":lower"]), "index edit");
    assert_eq!(git(&ws, &["show", ":new"]), "staged file");
    assert_eq!(
        std::fs::read_to_string(ws.join("lower")).unwrap(),
        "worktree edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(a_ws.join("lower")).unwrap(),
        "lower edit\n"
    );
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/autostash/"]), "");
    for folder in [&a_ws, &ws] {
        assert_eq!(
            git(folder, &["rev-parse", "HEAD^{tree}"]),
            git(&fx.path, &["rev-parse", &format!("{first}^{{tree}}")])
        );
    }
    assert_eq!(
        std::fs::read_to_string(ws.join("loose")).unwrap(),
        "untracked file\n"
    );
}

#[test]
fn restack_autostash_refuses_a_loose_file_in_the_way_before_publishing_either_change() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "middle");
    std::fs::write(b_ws.join("incoming"), "mine\n").unwrap();
    std::fs::write(a_ws.join("lower"), "my edit\n").unwrap();
    commit(&fx.path, "incoming", "theirs\n", "Upstream");
    let refused = change(&fx.path, &["restack", &b, "--autostash"], 1);
    assert_eq!(
        refused["error"]["code"], "untracked-in-the-way",
        "{a}: {refused}"
    );
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
    assert_eq!(
        std::fs::read_to_string(b_ws.join("incoming")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        std::fs::read_to_string(a_ws.join("lower")).unwrap(),
        "my edit\n"
    );
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/autostash/"]), "");
}

#[test]
fn restack_refuses_work_at_the_top_before_moving_the_bottom() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "upper");
    commit(&fx.path, "new-target", "target\n", "Upstream");
    let saved = git(
        &fx.path,
        &["rev-parse", &format!("refs/stw/changes/{a}/head")],
    );
    let extra = commit(&a_ws, "extra", "saved later\n", "Unrecorded");
    std::fs::write(b_ws.join("upper"), "local edit\n").unwrap();
    let refusal = change(&fx.path, &["restack", &a], 1);
    assert!(
        refusal["error"]["message"].as_str().unwrap().contains(&b),
        "{refusal}"
    );
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), extra);
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{a}/head")]
        ),
        saved
    );
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
    assert_eq!(
        std::fs::read_to_string(b_ws.join("upper")).unwrap(),
        "local edit\n"
    );
}

#[test]
fn conflict_listing_survives_damaged_records() {
    for damage in ["meta", "conflict"] {
        let fx = lines_fixture();
        let (a, _, first) = below(&fx, "lower");
        let (b, _, _) = above(&fx, &first, "upper");
        below(&fx, "extra");
        commit(&fx.path, "lower", "incoming\n", "Upstream");
        change(&fx.path, &["restack", &a], 0);
        let reference = if damage == "meta" {
            format!("refs/stw/changes/{a}/meta")
        } else {
            format!("refs/stw/data/conflicts/{a}")
        };
        let head = git(&fx.path, &["rev-parse", "HEAD"]);
        git(&fx.path, &["update-ref", &reference, &head]);
        let doc = change(&fx.path, &[], 0);
        let row = doc["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == b)
            .unwrap();
        assert_eq!(row["conflicts"]["state"], "unknown", "{doc}");
        assert!(row["conflicts"].get("value").is_none(), "{doc}");
        let code = if damage == "meta" {
            "unreadable-record"
        } else {
            "invalid-conflict-record"
        };
        assert!(
            doc["notices"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|finding| finding["code"] == code)
                .count()
                == 1,
            "{doc}"
        );
        let out = super::change::stw(&fx.path, &[]);
        assert!(out.status.success(), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("(conflicts unknown)"),
            "{out:?}"
        );
    }
}

#[test]
fn restack_keeps_separate_conflicts_and_a_clean_top_on_the_new_stack() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "middle");
    let (top, c_ws, _) = above(&fx, &second, "upper");
    commit(&fx.path, "lower", "new lower\n", "Upstream one");
    let target = commit(&fx.path, "middle", "new middle\n", "Upstream two");
    let doc = change(&fx.path, &["restack", &b], 0);
    assert_eq!(doc["conflicted"], true, "{doc}");
    let output = super::change::stw(&fx.path, &[]);
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .matches("(in conflict)")
            .count(),
        3
    );
    let list = change(&fx.path, &[], 0);
    for id in [&a, &b, &top] {
        let row = list["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == *id)
            .unwrap();
        assert!(
            !row["conflicts"]["value"].as_array().unwrap().is_empty(),
            "{row}"
        );
    }
    let rows = doc["conflicts"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["change"], a);
    assert_eq!(rows[1]["change"], b);
    assert_eq!(rows[0]["path"], "lower");
    assert_eq!(rows[1]["path"], "middle");
    assert!(doc["next"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["command"] == format!("stw change resolve {a}")));
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD^"]), target, "{doc}");
    assert_eq!(
        git(&b_ws, &["rev-parse", "HEAD^"]),
        git(&a_ws, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        git(&c_ws, &["rev-parse", "HEAD^"]),
        git(&b_ws, &["rev-parse", "HEAD"])
    );
    for name in ["lower", "middle"] {
        let file = std::fs::read_to_string(c_ws.join(name)).unwrap();
        assert!(file.contains("<<<<<<<"), "{doc}: {file}");
    }
    assert_eq!(
        std::fs::read_to_string(c_ws.join("upper")).unwrap(),
        "upper\n"
    );
    assert_eq!(git(&c_ws, &["status", "--porcelain"]), "");
    let bottom = change(&fx.path, &["show", &a], 0);
    assert_eq!(bottom["data"]["change"]["base"], target, "{bottom}");
    assert!(
        !bottom["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>()
            .as_array()
            .unwrap()
            .is_empty(),
        "{bottom}"
    );
    let upper = change(&fx.path, &["show", &b], 0);
    assert_eq!(
        upper["data"]["change"]["base"],
        git(&a_ws, &["rev-parse", "HEAD"]),
        "{upper}"
    );
    assert!(
        !upper["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>()
            .as_array()
            .unwrap()
            .is_empty(),
        "{upper}"
    );
    let stopped = change(&fx.path, &["restack", &b], 1);
    assert_eq!(stopped["error"]["code"], "conflicted", "{stopped}");
    assert_eq!(stopped["error"]["next"], format!("stw change resolve {a}"));
    change(&fx.path, &["resolve", &a], 0);
    change(&fx.path, &["resolve", &a, "--abort"], 0);
}

#[test]
fn restack_refuses_a_fork_but_a_leaf_names_the_sibling_it_leaves_where_it_is() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "left");
    let (c, c_ws, sibling) = above(&fx, &first, "right");
    let target = commit(&fx.path, "new-target", "target\n", "Upstream");
    let refused = change(&fx.path, &["restack", &a], 1);
    assert_eq!(refused["error"]["code"], "branched-stack", "{refused}");
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
    let preview = change(&fx.path, &["restack", &b, "--dry-run"], 0);
    assert_eq!(preview["left_behind"], serde_json::json!([c]), "{preview}");
    let result = change(&fx.path, &["restack", &b], 0);
    assert_eq!(result["stack"], serde_json::json!([a, b]), "{result}");
    assert_eq!(result["left_behind"], serde_json::json!([c]), "{result}");
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD^"]), target);
    assert_eq!(
        git(&b_ws, &["rev-parse", "HEAD^"]),
        git(&a_ws, &["rev-parse", "HEAD"])
    );
    assert_eq!(git(&c_ws, &["rev-parse", "HEAD"]), sibling);
    assert!(!c_ws.join("new-target").exists());
}

#[test]
fn restack_saves_unrecorded_commits_and_undo_returns_to_that_stand() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "upper");
    commit(&b_ws, "extra", "saved first\n", "Extra work");
    let before = git(&b_ws, &["rev-parse", "HEAD^{tree}"]);
    commit(&fx.path, "new-target", "target\n", "Upstream");
    let moved = change(&fx.path, &["restack", &a], 0);
    assert_eq!(moved["auto_save"].as_array().unwrap().len(), 1, "{moved}");
    assert!(moved["auto_save"][0]["line"].as_str().unwrap().contains(&b));
    assert_eq!(git(&b_ws, &["show", "HEAD:extra"]), "saved first");
    run(
        &fx.path,
        "terra-1",
        &["undo", moved["operation"].as_str().unwrap()],
        0,
    );
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD^{tree}"]), before, "{b}");
    assert_eq!(
        git(&a_ws, &["rev-parse", "HEAD^{tree}"]),
        git(&fx.path, &["rev-parse", &format!("{first}^{{tree}}")])
    );
}

#[test]
fn restack_does_not_replace_a_lower_conflict_when_an_upper_commit_edits_the_same_path() {
    let fx = lines_fixture();
    let (a, _, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "upper");
    commit(&b_ws, "lower", "upper edit\n", "Edit lower");
    change(&b_ws, &["save", &b], 0);
    commit(&fx.path, "lower", "upstream\n", "Upstream");
    let result = change(&fx.path, &["restack", &a], 0);
    let shown = git(&b_ws, &["show", "HEAD:lower"]);
    for side in ["upstream", "lower", "upper edit"] {
        assert!(shown.contains(side), "{side}: {shown}, {result}");
    }
}

#[test]
fn restack_refuses_to_drop_an_unlanded_base_outside_the_named_line() {
    let fx = lines_fixture();
    git(&fx.path, &["checkout", "-q", "-b", "colleague"]);
    let theirs = has(&fx, &fx.path, "theirs");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (b, b_ws, head) = above(&fx, &theirs, "upper");
    commit(&fx.path, "new-target", "target\n", "Upstream");
    let refused = change(&fx.path, &["restack", &b], 1);
    assert_eq!(refused["error"]["code"], "base-not-landed", "{refused}");
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn restack_moves_another_authors_stand_and_leaves_their_claim_with_them() {
    let fx = lines_fixture();
    let (a, a_ws, _) = below(&fx, "lower");
    run(&fx.path, "terra-1", &["claim", &a], 0);
    let target = commit(&fx.path, "new-target", "target\n", "Upstream");
    run(&fx.path, "terra-2", &["change", "restack", &a], 0);
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD^"]), target);
    let after = change(&fx.path, &["show", &a], 0);
    assert_eq!(
        after["data"]["change"]["claim"]["actor"], "terra-1",
        "{after}"
    );
}

#[test]
fn restack_undo_recovers_when_all_saved_heads_moved_before_the_first_checkout() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "upper");
    commit(&fx.path, "new-target", "target\n", "Upstream");
    let stopped = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "run-after-refs")
        .env("STW_ACTOR", "script")
        .args(["change", "restack", &a])
        .output()
        .unwrap();
    assert_eq!(stopped.status.code(), None, "{stopped:?}");
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
    for id in [&a, &b] {
        let saved = git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{id}/head")],
        );
        assert_eq!(
            git(&fx.path, &["show", &format!("{saved}:new-target")]),
            "target"
        );
    }
    let interrupted = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "run-after-refs")
        .arg("undo")
        .output()
        .unwrap();
    assert_eq!(interrupted.status.code(), None, "{interrupted:?}");
    run(&fx.path, "terra-1", &["undo"], 0);
    for (id, ws, original) in [(&a, &a_ws, &first), (&b, &b_ws, &second)] {
        let saved = git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{id}/head")],
        );
        assert_eq!(git(ws, &["rev-parse", "HEAD"]), saved);
        assert_eq!(
            git(ws, &["rev-parse", "HEAD^{tree}"]),
            git(&fx.path, &["rev-parse", &format!("{original}^{{tree}}")])
        );
        assert_eq!(git(ws, &["status", "--porcelain"]), "");
    }
}

#[test]
fn interrupted_restack_undo_names_an_unexpected_cached_head() {
    let fx = lines_fixture();
    let (a, _, first) = below(&fx, "lower");
    let (b, b_ws, earlier) = above(&fx, &first, "middle");
    let latest = commit(&b_ws, "extra", "extra\n", "extra");
    change(&b_ws, &["save", &b], 0);
    above(&fx, &latest, "upper");
    commit(&fx.path, "new-target", "target\n", "Upstream");
    let stopped = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "run-after-refs")
        .env("STW_ACTOR", "script")
        .args(["change", "restack", &a])
        .output()
        .unwrap();
    assert_eq!(stopped.status.code(), None, "{stopped:?}");
    let reference = format!("refs/stw/changes/{b}/head");
    let saved = git(&fx.path, &["rev-parse", &reference]);
    let local = fx.path.join(format!(".git/stw/changes/{b}.json"));
    let mut doc: Value = serde_json::from_slice(&std::fs::read(&local).unwrap()).unwrap();
    doc["saved_head"] = serde_json::json!(earlier);
    std::fs::write(&local, serde_json::to_vec(&doc).unwrap()).unwrap();
    let refused = run(&fx.path, "terra-1", &["undo"], 1);
    assert_eq!(refused["error"]["code"], "moved-since", "{refused}");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(message.contains(&earlier[..8]), "{refused}");
    assert!(message.contains(&saved[..8]), "{refused}");
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), saved);
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), latest);
}

#[test]
fn interrupted_restack_undo_still_respects_a_pending_review() {
    let fx = lines_fixture();
    let (a, _, first) = below(&fx, "lower");
    let (b, b_ws, old) = above(&fx, &first, "upper");
    commit(&fx.path, "new-target", "target\n", "Upstream");
    let stopped = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "run-after-refs")
        .env("STW_ACTOR", "script")
        .args(["change", "restack", &a])
        .output()
        .unwrap();
    assert_eq!(stopped.status.code(), None, "{stopped:?}");
    let new = git(
        &fx.path,
        &["rev-parse", &format!("refs/stw/changes/{b}/head")],
    );
    let local = fx.path.join(format!(".git/stw/changes/{b}.json"));
    let prior = std::fs::read(&local).unwrap();
    let mut doc: Value = serde_json::from_slice(&prior).unwrap();
    doc["saved_head"] = serde_json::json!(new);
    std::fs::write(&local, serde_json::to_vec(&doc).unwrap()).unwrap();
    git(&b_ws, &["checkout", "-q", "--detach", &new]);
    review(&fx.path, "terra-1", &["start", &b, "--ps", "2"], 0);
    git(&b_ws, &["checkout", "-q", "--detach", &old]);
    std::fs::write(local, prior).unwrap();
    let refused = run(&fx.path, "terra-1", &["undo"], 1);
    assert_eq!(refused["error"]["code"], "review-running", "{refused}");
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), old);
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{b}/head")]
        ),
        new
    );
}

#[test]
fn restack_checkout_failure_does_not_discard_local_edits_when_undo_recovers() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "upper");
    commit(&fx.path, "new-target", "target\n", "Upstream");
    let dir = tempfile::tempdir().unwrap();
    let path = super::change::fake_git(
        dir.path(),
        r#"
case "$*" in
    *"reset --keep --quiet "*)
        if test -f "$0.moved"; then exit 1; fi
        touch "$0.moved"
        ;;
esac"#,
    );
    let refused = super::change::json_with_path(&fx.path, &["restack", &a], &path, 1);
    assert_eq!(refused["error"]["code"], "restack-checkout", "{refused}");
    let hint = refused["error"]["next"].as_str().unwrap();
    let op = hint.strip_prefix("stw undo ").unwrap();
    assert!(a_ws.join("new-target").exists());
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
    std::fs::write(b_ws.join("upper"), "local edit\n").unwrap();
    run(&fx.path, "terra-1", &["undo", op], 1);
    assert_eq!(
        std::fs::read_to_string(b_ws.join("upper")).unwrap(),
        "local edit\n"
    );
    assert!(a_ws.join("new-target").exists());
    std::fs::write(b_ws.join("upper"), "upper\n").unwrap();
    run(&fx.path, "terra-1", &["undo", op], 0);
    for (id, ws, original) in [(&a, &a_ws, &first), (&b, &b_ws, &second)] {
        assert_eq!(
            git(ws, &["rev-parse", "HEAD"]),
            git(
                &fx.path,
                &["rev-parse", &format!("refs/stw/changes/{id}/head")]
            )
        );
        assert_eq!(
            git(ws, &["rev-parse", "HEAD^{tree}"]),
            git(&fx.path, &["rev-parse", &format!("{original}^{{tree}}")])
        );
    }
}

#[test]
fn restack_undo_preserves_a_child_base_with_different_files() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "middle");
    std::fs::write(a_ws.join("lower"), "amended\n").unwrap();
    git(&a_ws, &["commit", "-qa", "--amend", "--no-edit"]);
    change(&a_ws, &["save", &a], 0);
    advance(&fx, "upstream", "one\n");
    let moved = change(&fx.path, &["restack", &b], 0);
    run(
        &fx.path,
        "terra-1",
        &["undo", moved["operation"].as_str().unwrap()],
        0,
    );
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD^"]), first);
}

#[test]
fn restack_undo_keeps_the_child_on_the_reworded_parent() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "middle");
    commit(&b_ws, "extra", "extra\n", "More");
    change(&b_ws, &["save", &b], 0);
    let child = git(&b_ws, &["rev-parse", "HEAD"]);
    let (_, c_ws, _) = above(&fx, &child, "upper");
    let message = git(&a_ws, &["log", "-1", "--format=%B"]);
    git(
        &a_ws,
        &["commit", "--amend", "-m", &format!("Reworded {message}")],
    );
    change(&a_ws, &["save", &a], 0);
    let parent = git(&a_ws, &["rev-parse", "HEAD"]);
    assert_ne!(parent, first);
    advance(&fx, "upstream", "one\n");
    let moved = change(&fx.path, &["restack", &b], 0);
    let interrupted = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "after-prepare")
        .args(["undo", moved["operation"].as_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(interrupted.status.code(), None, "{interrupted:?}");
    run(
        &fx.path,
        "terra-1",
        &["undo", moved["operation"].as_str().unwrap()],
        0,
    );
    let parent = git(&a_ws, &["rev-parse", "HEAD"]);
    assert_eq!(
        git(&c_ws, &["rev-parse", "HEAD^"]),
        git(&b_ws, &["rev-parse", "HEAD"])
    );
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD^^"]), parent);
    assert_eq!(
        git(&b_ws, &["rev-parse", "HEAD^^{tree}"]),
        git(&b_ws, &["rev-parse", &format!("{second}^{{tree}}")])
    );
}

#[test]
fn restack_keeps_an_unmoved_parent_and_is_idempotent_after_an_amend() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "middle");
    let (c, c_ws, _) = above(&fx, &second, "upper");
    std::fs::write(a_ws.join("lower"), "amended\n").unwrap();
    git(&a_ws, &["commit", "-qa", "--amend", "--no-edit"]);
    change(&a_ws, &["save", &a], 0);
    change(&fx.path, &["restack", &c], 0);
    for ws in [&b_ws, &c_ws] {
        assert_eq!(git(ws, &["show", "HEAD:lower"]), "amended");
    }
    let heads = || [&a_ws, &b_ws, &c_ws].map(|ws| git(ws, &["rev-parse", "HEAD"]));
    let before = heads();
    let again = change(&fx.path, &["restack", &b], 0);
    assert_eq!(heads(), before, "{again}");
    assert_eq!(again["writes"], serde_json::json!([]), "{again}");
    assert!(again["operation"].is_null());
}

#[test]
fn restack_refuses_to_drop_a_foreign_commit_between_two_members() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    git(&fx.path, &["checkout", "-q", "-b", "foreign", &first]);
    let extra = commit(&fx.path, "mine", "keep me\n", "No Change");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (b, b_ws, second) = above(&fx, &extra, "upper");
    super::change_follows::legacy_link(&fx, &b, &format!("change:{a}"));
    commit(&fx.path, "upstream", "updated\n", "Target");
    let refused = change(&fx.path, &["restack", &b], 1);
    assert_eq!(refused["error"]["code"], "base-not-landed", "{refused}");
    let next = refused["error"]["next"].as_str().unwrap();
    assert!(next.contains(&extra), "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Save"),
        "{refused}"
    );
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
    assert_eq!(git(&b_ws, &["show", "HEAD:mine"]), "keep me");
}

#[test]
fn restack_preserves_the_published_top_and_its_lower_member() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "upper");
    let remote = fx.path.parent().unwrap().join("remote.git");
    git(
        &fx.path,
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    );
    git(
        &fx.path,
        &["remote", "set-url", "origin", remote.to_str().unwrap()],
    );
    review(&fx.path, "terra-1", &["start", &b], 0);
    vote(&fx, "sol-1", &second, "Code-Review=+2");
    run(
        &fx.path,
        "terra-1",
        &["change", "publish", &b, "--branch", "topic"],
        0,
    );
    commit(&fx.path, "upstream", "updated\n", "Target");
    let refused = change(&fx.path, &["restack", &a], 1);
    assert_eq!(refused["error"]["code"], "published", "{refused}");
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
}

#[test]
fn restack_reports_the_clear_that_moves_with_a_clean_member() {
    let fx = lines_fixture();
    let (a, _, first) = super::local_review_autocarry::cleared(&fx);
    advance(&fx, "another", "upstream\n");
    let done = run(&fx.path, "terra-1", &["change", "restack", &a], 0);
    assert_eq!(done["carry"][&a]["carried"], true, "{done}");
    assert_eq!(done["carry"][&a]["from"], first);
    let status = review(&fx.path, "terra-1", &["status", &a], 0);
    assert_eq!(
        status["data"]["items"][0]["patch_sets"][1]["verdict"], "clear-carried",
        "{status}"
    );
}

#[test]
fn undo_does_not_touch_a_reviewed_child_on_an_unchanged_ancestor() {
    for pending in [false, true] {
        let fx = lines_fixture();
        let (a, a_ws, first) = below(&fx, "lower");
        let (b, b_ws, second) = above(&fx, &first, "middle");
        let (_, c_ws, third) = above(&fx, &second, "upper");
        for file in ["two", "three"] {
            commit(&a_ws, file, "more\n", file);
            change(&a_ws, &["save", &a], 0);
        }
        review(&fx.path, "terra-1", &["start", &b], 0);
        if !pending {
            vote(&fx, "sol-1", &second, "Code-Review=+2");
        }
        run(&a_ws, "terra-1", &["undo"], 0);
        assert_eq!(git(&a_ws, &["rev-parse", "HEAD^"]), first);
        assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
        assert_eq!(git(&c_ws, &["rev-parse", "HEAD"]), third);
    }
}

#[test]
fn undo_reconnects_a_grandchild_to_the_copy_of_an_earlier_commit() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "middle");
    let (_, c_ws, _) = above(&fx, &second, "upper");
    commit(&b_ws, "later", "another\n", "Later");
    change(&b_ws, &["save", &b], 0);
    advance(&fx, "upstream", "one\n");
    change(&a_ws, &["rebase", &a], 0);
    let preview = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&a_ws)
        .env("STW_AGENT", "terra-1")
        .args(["undo", "--dry-run"])
        .output()
        .unwrap();
    let text = String::from_utf8(preview.stdout).unwrap();
    assert!(
        text.contains(&format!("onto the restored commit of {b}")),
        "{text}"
    );
    run(&a_ws, "terra-1", &["undo"], 0);
    assert_eq!(
        git(&c_ws, &["rev-parse", "HEAD^"]),
        git(&b_ws, &["rev-parse", "HEAD^"])
    );
    assert_ne!(git(&c_ws, &["rev-parse", "HEAD^"]), second);
    assert!(!c_ws.join("later").exists());
}

#[test]
fn undo_parent_also_reconnects_children_outside_the_record() {
    for reword in [false, true] {
        let fx = lines_fixture();
        let (a, a_ws, first) = below(&fx, "lower");
        let (_, b_ws, second) = above(&fx, &first, "middle");
        let (_, c_ws, _) = above(&fx, &second, "upper");
        let (_, sibling, _) = above(&fx, &first, "sibling");
        if reword {
            let message = git(&a_ws, &["log", "-1", "--format=%B"]);
            git(
                &a_ws,
                &["commit", "--amend", "-m", &format!("Reworded {message}")],
            );
            change(&a_ws, &["save", &a], 0);
        } else {
            advance(&fx, "upstream", "one\n");
            change(&a_ws, &["rebase", &a], 0);
        }
        run(&fx.path, "terra-1", &["claim", &a], 0);
        let foreign = |args: &[&str]| {
            let denied = run(&a_ws, "other-1", args, 1);
            assert_eq!(denied["error"]["code"], "claimed-by-other", "{denied}");
        };
        foreign(&["undo"]);
        // A tree-preserving move may keep local files in the child.
        std::fs::write(b_ws.join("middle"), "dirty\n").unwrap();
        let stopped = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&a_ws)
            .env(
                "STW_UNDO_KILL_AT",
                if reword {
                    "run-after-refs"
                } else {
                    "after-prepare"
                },
            )
            .env("STW_AGENT", "terra-1")
            .arg("undo")
            .output()
            .unwrap();
        assert_eq!(stopped.status.code(), None, "{stopped:?}");
        foreign(&["undo", "--abort"]);
        foreign(&["undo"]);
        run(&a_ws, "terra-1", &["undo"], 0);
        let head = |ws: &Path| git(ws, &["rev-parse", "HEAD"]);
        assert_eq!(
            std::fs::read_to_string(b_ws.join("middle")).unwrap(),
            "dirty\n"
        );
        assert_ne!(head(&a_ws), first);
        for ws in [&b_ws, &sibling] {
            assert_eq!(git(ws, &["rev-parse", "HEAD^"]), head(&a_ws));
        }
        assert_eq!(git(&c_ws, &["rev-parse", "HEAD^"]), head(&b_ws));
        foreign(&["redo"]);
        let redone = run(&a_ws, "terra-1", &["redo"], 0);
        if reword {
            assert_eq!(git(&b_ws, &["rev-parse", "HEAD^"]), head(&a_ws), "{redone}");
        } else {
            assert_eq!(git(&b_ws, &["rev-parse", "HEAD^"]), first);
        }
    }
}

#[test]
fn restack_undo_reuses_the_restored_parent_for_an_empty_child() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let started = change(
        &fx.path,
        &["start", "--name", "follower", "--base", &first],
        0,
    );
    let ws = PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    let message = git(&a_ws, &["log", "-1", "--format=%B"]);
    git(
        &a_ws,
        &["commit", "--amend", "-m", &format!("Reworded {message}")],
    );
    change(&a_ws, &["save", &a], 0);
    advance(&fx, "upstream", "one\n");
    let moved = change(&fx.path, &["restack", &a], 0);
    run(
        &fx.path,
        "terra-1",
        &["undo", moved["operation"].as_str().unwrap()],
        0,
    );
    assert_eq!(
        git(&ws, &["rev-parse", "HEAD"]),
        git(&a_ws, &["rev-parse", "HEAD"])
    );
}

#[test]
fn restack_undo_redo_resolves_the_original_conflict_before_the_suffix() {
    let fx = lines_fixture();
    let (_, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "middle");
    commit(&b_ws, "suffix", "more\n", "Second");
    change(&b_ws, &["save", &b], 0);
    commit(&fx.path, "middle", "upstream\n", "Upstream");
    let moved = change(&fx.path, &["restack", &b], 0);
    run(
        &fx.path,
        "terra-1",
        &["undo", moved["operation"].as_str().unwrap()],
        0,
    );
    run(&fx.path, "terra-1", &["redo"], 0);
    assert_eq!(
        git(&b_ws, &["rev-parse", "HEAD^^"]),
        git(&a_ws, &["rev-parse", "HEAD"])
    );
    change(&fx.path, &["resolve", &b], 0);
    assert!(!b_ws.join("suffix").exists());
    super::change_resolve::solve(&b_ws, "middle", "solved\n");
    change(&fx.path, &["resolve", &b, "--done"], 0);
    assert_eq!(git(&b_ws, &["show", "HEAD^:middle"]), "solved");
    assert_eq!(git(&b_ws, &["show", "HEAD:suffix"]), "more");
}

#[test]
fn restack_resolve_starts_at_the_oldest_path_and_each_done_is_one_undo() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "middle");
    let (c, c_ws, _) = above(&fx, &second, "upper");
    commit(&fx.path, "lower", "new lower\n", "Upstream one");
    commit(&fx.path, "middle", "new middle\n", "Upstream two");
    let trees = || [&a_ws, &b_ws, &c_ws].map(|ws| git(ws, &["rev-parse", "HEAD^{tree}"]));
    let before = trees();
    change(&fx.path, &["restack", &c], 0);
    let conflicted = trees();
    let opened = change(&fx.path, &["resolve", &c], 0);
    assert_eq!(
        opened["data"]["items"][0]["changes"][0]["change"], a,
        "{opened}"
    );
    super::change_resolve::solve(&a_ws, "lower", "solved a\n");
    let first_done = change(&fx.path, &["resolve", &c, "--done"], 0);
    assert_eq!(
        first_done["data"]["items"][0]["changes"][0]["next_conflict"]["change"], b,
        "{first_done}"
    );
    for ws in [&a_ws, &b_ws, &c_ws] {
        assert_eq!(git(ws, &["show", "HEAD:lower"]), "solved a");
    }
    let after_a = change(&fx.path, &["show", &a], 0);
    let after_b = change(&fx.path, &["show", &b], 0);
    assert_eq!(
        after_a["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!([]),
        "{after_a}"
    );
    assert_eq!(
        after_b["data"]["change"]["base"],
        git(&a_ws, &["rev-parse", "HEAD"]),
        "{after_b}"
    );
    assert_eq!(
        after_b["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>()
            .as_array()
            .unwrap()
            .len(),
        1,
        "{after_b}"
    );
    for shown in [&after_a, &after_b] {
        let item = &shown["data"]["change"];
        let tip = item["patch_sets"].as_array().unwrap().last().unwrap();
        assert_eq!(tip["head"], item["head"]);
        assert_eq!(
            tip["base"],
            serde_json::json!({"state":"ok","value":item["base"]})
        );
    }
    let half = trees();
    let opened = change(&fx.path, &["resolve", &c], 0);
    assert_eq!(
        opened["data"]["items"][0]["changes"][0]["change"], b,
        "{opened}"
    );
    super::change_resolve::solve(&b_ws, "middle", "solved b\n");
    change(&fx.path, &["resolve", &b, "--done"], 0);
    assert_eq!(git(&c_ws, &["show", "HEAD:middle"]), "solved b");
    assert_eq!(git(&c_ws, &["show", "HEAD:upper"]), "upper");
    for id in [&a, &b, &c] {
        let doc = change(&fx.path, &["show", id], 0);
        assert_eq!(
            doc["data"]["change"]["conflicts"]["value"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| file["path"].clone())
                .collect::<Value>(),
            serde_json::json!([]),
            "{doc}"
        );
    }
    for (state, active) in [
        (half, vec![&b]),
        (conflicted, vec![&a, &b]),
        (before, vec![]),
    ] {
        run(&fx.path, "terra-1", &["undo"], 0);
        assert_eq!(trees(), state);
        for id in [&a, &b] {
            let shown = change(&fx.path, &["show", id], 0);
            let conflicts = shown["data"]["change"]["conflicts"]["value"]
                .as_array()
                .unwrap();
            assert_eq!(!conflicts.is_empty(), active.contains(&id), "{shown}");
        }
    }
}

#[test]
fn restack_checks_ignored_files_in_the_upper_worktree_before_any_move() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (_, b_ws, second) = above(&fx, &first, "middle");
    commit(&fx.path, "target-file", "target\n", "Target");
    std::fs::write(fx.path.join(".git/info/exclude"), "target-file\n").unwrap();
    std::fs::write(b_ws.join("target-file"), "kept\n").unwrap();
    let refusal = change(&fx.path, &["restack", &a], 1);
    assert_eq!(refusal["error"]["code"], "ignored-in-the-way", "{refusal}");
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
    assert_eq!(
        std::fs::read_to_string(b_ws.join("target-file")).unwrap(),
        "kept\n"
    );
}

#[test]
fn restack_rechecks_the_target_and_links_after_the_plan_before_writing() {
    use super::change::{fake_git_wrapping, json_with_path, real_git};
    for relink in [false, true] {
        let fx = lines_fixture();
        let (a, a_ws, first) = below(&fx, "lower");
        let (b, b_ws, second) = above(&fx, &first, "upper");
        let base = git(&fx.path, &["rev-parse", "main"]);
        let next = commit(&fx.path, "new-target", "target\n", "Upstream");
        let (reference, replacement) = if relink {
            let name = format!("refs/stw/changes/{b}/meta");
            let old = git(&fx.path, &["rev-parse", &name]);
            super::change_follows::legacy_link(&fx, &b, "refs/heads/main");
            let fresh = git(&fx.path, &["rev-parse", &name]);
            git(&fx.path, &["update-ref", &name, &old]);
            (name, fresh)
        } else {
            ("refs/heads/main".to_string(), base)
        };
        let bin = crate::common::tempdir();
        let path = fake_git_wrapping(
            bin.path(),
            "ls-files",
            "",
            &format!(
                "'{}' update-ref {reference} {replacement} >&2",
                real_git().display()
            ),
        );
        let refused = json_with_path(&fx.path, &["restack", &a], &path, 1);
        assert!(
            matches!(
                refused["error"]["code"].as_str(),
                Some("stack-moved" | "target-moved" | "moved-since")
            ),
            "{refused}"
        );
        assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), first);
        assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), replacement);
        assert_ne!(replacement, next);
    }
}

#[test]
fn restack_resolve_leaves_an_upper_edit_and_open_solution_in_place_then_retries() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "middle");
    run(&fx.path, "terra-1", &["claim", &b], 0);
    commit(&fx.path, "lower", "new lower\n", "Upstream");
    run(&fx.path, "terra-2", &["change", "restack", &a], 0);
    let initial = [&a_ws, &b_ws].map(|ws| git(ws, &["rev-parse", "HEAD"]));
    let opened = change(&fx.path, &["resolve", &b], 0);
    assert_eq!(opened["data"]["items"][0]["changes"][0]["change"], a);
    super::change_resolve::solve(&a_ws, "lower", "work saved\n");
    std::fs::write(b_ws.join("middle"), "local edit\n").unwrap();
    let blocked = change(&fx.path, &["resolve", &b, "--done"], 1);
    assert_eq!(blocked["error"]["code"], "uncommitted-work", "{blocked}");
    assert_eq!(
        std::fs::read_to_string(b_ws.join("middle")).unwrap(),
        "local edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(a_ws.join("lower")).unwrap(),
        "work saved\n"
    );
    assert_eq!(
        [&a_ws, &b_ws].map(|ws| git(ws, &["rev-parse", "HEAD"])),
        initial
    );
    std::fs::write(b_ws.join("middle"), "middle\n").unwrap();
    let done = change(&fx.path, &["resolve", &b, "--done"], 0);
    assert!(
        done["operation"].as_str().unwrap().starts_with("resolve-"),
        "{done}"
    );
    assert_eq!(git(&b_ws, &["show", "HEAD:lower"]), "work saved");
    let after = change(&fx.path, &["show", &b], 0);
    assert_eq!(after["data"]["change"]["claim"]["actor"], "terra-1");
    run(&fx.path, "terra-2", &["undo"], 0);
    let reopened = change(&fx.path, &["resolve", &b], 0);
    assert_eq!(reopened["data"]["items"][0]["changes"][0]["change"], a);
    change(&fx.path, &["resolve", &b, "--abort"], 0);
    assert!(std::fs::read_to_string(b_ws.join("lower"))
        .unwrap()
        .contains("<<<<<<<"));
}

#[test]
fn restack_done_keeps_the_owners_staged_and_unstaged_work_beside_the_conflict() {
    let fx = lines_fixture();
    commit(&fx.path, "other", "ordinary\n", "Tracked beside the work");
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "middle");
    commit(&fx.path, "lower", "new lower\n", "Upstream");
    change(&fx.path, &["restack", &a], 0);
    change(&fx.path, &["resolve", &b], 0);
    super::change_resolve::solve(&a_ws, "lower", "solved a\n");
    std::fs::write(a_ws.join("lines.txt"), "staged edit\n").unwrap();
    git(&a_ws, &["add", "lines.txt"]);
    std::fs::write(a_ws.join("lines.txt"), "unstaged edit\n").unwrap();
    let unsafe_index = change(&fx.path, &["resolve", &b, "--done"], 1);
    assert_eq!(
        unsafe_index["error"]["code"], "resolve-staged",
        "{unsafe_index}"
    );
    assert_eq!(git(&a_ws, &["show", ":lines.txt"]), "staged edit");
    assert_eq!(
        std::fs::read_to_string(a_ws.join("lines.txt")).unwrap(),
        "unstaged edit\n"
    );
    std::fs::write(a_ws.join("lines.txt"), "staged edit\n").unwrap();
    std::fs::write(a_ws.join("extra"), "untracked edit\n").unwrap();
    std::fs::write(a_ws.join("other"), "unstaged edit\n").unwrap();
    change(&fx.path, &["resolve", &b, "--done"], 0);
    assert_eq!(
        std::fs::read_to_string(a_ws.join("lines.txt")).unwrap(),
        "staged edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(a_ws.join("other")).unwrap(),
        "unstaged edit\n"
    );
    assert_eq!(
        std::fs::read_to_string(a_ws.join("extra")).unwrap(),
        "untracked edit\n"
    );
    for ws in [&a_ws, &b_ws] {
        assert_eq!(git(ws, &["show", "HEAD:lower"]), "solved a");
    }
    assert_eq!(
        git(&b_ws, &["rev-parse", "HEAD^"]),
        git(&a_ws, &["rev-parse", "HEAD"])
    );
}

#[test]
fn restack_done_replays_work_saved_above_the_markers_in_any_member() {
    for own in [0, 1, 2] {
        let fx = lines_fixture();
        let (a, a_ws, first) = below(&fx, "lower");
        let (b, b_ws, second) = above(&fx, &first, "middle");
        let (c, c_ws, _) = above(&fx, &second, "upper");
        commit(&fx.path, "lower", "different\n", "Upstream");
        change(&fx.path, &["restack", &c], 0);
        let all = [(&a, &a_ws), (&b, &b_ws), (&c, &c_ws)];
        let (id, ws) = all[own];
        commit(ws, "later", "later work\n", "New work");
        change(ws, &["save", id], 0);
        let before = all.map(|(_, ws)| git(ws, &["rev-parse", "HEAD^{tree}"]));
        let opened = change(&fx.path, &["resolve", &c], 0);
        assert_eq!(
            opened["data"]["items"][0]["changes"][0]["change"], a,
            "{opened}"
        );
        super::change_resolve::solve(&a_ws, "lower", "solved\n");
        let saved = all.map(|(id, _)| {
            git(
                &fx.path,
                &["rev-parse", &format!("refs/stw/changes/{id}/head")],
            )
        });
        let done = change(&fx.path, &["resolve", &a, "--done"], 0);
        let rows = done["data"]["items"][0]["changes"].as_array().unwrap();
        assert_eq!(rows.len(), all.len(), "{done}");
        for (idx, (id, ws)) in all.iter().enumerate() {
            assert_eq!(rows[idx]["change"], **id);
            assert_eq!(rows[idx]["before"], saved[idx]);
            assert_eq!(rows[idx]["after"], git(ws, &["rev-parse", "HEAD"]));
        }
        for (index, (id, ws)) in all.iter().enumerate() {
            assert_eq!(git(ws, &["show", "HEAD:lower"]), "solved", "{own} {done}");
            assert_eq!(ws.join("later").exists(), index >= own, "{id} {done}");
            let shown = change(&fx.path, &["show", id], 0);
            assert_eq!(
                shown["data"]["change"]["conflicts"]["value"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|file| file["path"].clone())
                    .collect::<Value>(),
                serde_json::json!([]),
                "{shown}"
            );
        }
        assert_eq!(git(&c_ws, &["show", "HEAD:later"]), "later work");
        run(&fx.path, "terra-1", &["undo"], 0);
        assert_eq!(
            all.map(|(_, ws)| git(ws, &["rev-parse", "HEAD^{tree}"])),
            before
        );
    }
}

#[test]
fn restack_done_leaves_a_closed_or_relinked_top_behind_and_names_it() {
    for close in [true, false] {
        let fx = lines_fixture();
        let (a, a_ws, first) = below(&fx, "lower");
        let (_, b_ws, second) = above(&fx, &first, "middle");
        let (c, c_ws, _) = above(&fx, &second, "upper");
        commit(&fx.path, "lower", "different\n", "Upstream");
        change(&fx.path, &["restack", &c], 0);
        let old = git(&c_ws, &["rev-parse", "HEAD"]);
        if close {
            change(&fx.path, &["abandon", &c], 0);
        } else {
            super::change_follows::legacy_link(&fx, &c, "refs/heads/main");
        }
        change(&fx.path, &["resolve", &a], 0);
        super::change_resolve::solve(&a_ws, "lower", "solved\n");
        let done = change(&fx.path, &["resolve", &a, "--done"], 0);
        assert_eq!(
            done["data"]["items"][0]["changes"][0]["left_behind"],
            serde_json::json!([c]),
            "{done}"
        );
        assert_eq!(git(&b_ws, &["show", "HEAD:lower"]), "solved");
        assert_eq!(
            change(&fx.path, &["show", &c], 0)["data"]["change"]["head"],
            old
        );
    }
}

#[test]
fn restack_done_after_a_stop_keeps_the_whole_line_live_and_landable() {
    for point in ["resolve-after-note", "run-after-refs"] {
        let fx = lines_fixture();
        let (a, a_ws, first) = below(&fx, "lower");
        let (b, b_ws, second) = above(&fx, &first, "middle");
        let (c, c_ws, _) = above(&fx, &second, "upper");
        commit(&fx.path, "lower", "different\n", "Upstream");
        change(&fx.path, &["restack", &a], 0);
        change(&fx.path, &["resolve", &c], 0);
        super::change_resolve::solve(&a_ws, "lower", "solved\n");
        let killed = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_UNDO_KILL_AT", point)
            .args(["change", "resolve", &a, "--done"])
            .output()
            .unwrap();
        assert_eq!(killed.status.code(), None, "{point} {killed:?}");
        let done = change(&fx.path, &["resolve", &a], 0);
        assert!(
            done["data"]["items"][0]["changes"][0]["next_conflict"].is_null(),
            "{done}"
        );
        for (id, ws) in [(&a, &a_ws), (&b, &b_ws), (&c, &c_ws)] {
            let shown = change(&fx.path, &["show", id], 0);
            assert_eq!(
                shown["data"]["change"]["conflicts"]["value"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|file| file["path"].clone())
                    .collect::<Value>(),
                serde_json::json!([]),
                "{point}: {shown}"
            );
            assert_eq!(
                shown["data"]["change"]["head"],
                git(ws, &["rev-parse", "HEAD"]),
                "{point}: {shown}"
            );
            assert_eq!(git(ws, &["show", "HEAD:lower"]), "solved", "{point}");
        }
        for id in [&a, &b, &c] {
            change(&fx.path, &["land", id], 0);
        }
        for (path, expected) in [
            ("lower", "solved"),
            ("middle", "middle"),
            ("upper", "upper"),
        ] {
            assert_eq!(
                git(&fx.path, &["show", &format!("main:{path}")]),
                expected,
                "{point}"
            );
        }
    }
}

#[test]
fn restack_does_not_finish_only_the_owner_when_its_folder_disappears() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "middle");
    commit(&fx.path, "lower", "different\n", "Upstream");
    change(&fx.path, &["restack", &b], 0);
    change(&fx.path, &["resolve", &a], 0);
    super::change_resolve::solve(&a_ws, "lower", "solved\n");
    let stopped = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "resolve-after-note")
        .args(["change", "resolve", &a, "--done"])
        .output()
        .unwrap();
    assert_eq!(stopped.status.code(), None, "{stopped:?}");
    let saved = git(&a_ws, &["rev-parse", "HEAD"]);
    let old = git(&b_ws, &["rev-parse", "HEAD"]);
    let elsewhere = fx.path.parent().unwrap().join("kept-worktree");
    std::fs::rename(&a_ws, &elsewhere).unwrap();
    let denied = change(&fx.path, &["abandon", &a], 1);
    assert_eq!(denied["error"]["code"], "no-worktree", "{denied}");
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), old);
    std::fs::rename(&elsewhere, &a_ws).unwrap();
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), saved);
    change(&fx.path, &["resolve", &a, "--done"], 0);
    assert_eq!(git(&b_ws, &["show", "HEAD:lower"]), "solved");
}

#[test]
fn restack_done_previews_ignored_upper_paths_and_rechecks_after_the_preview() {
    use super::change::{fake_git_wrapping, json_with_path};
    for race in [false, true] {
        let fx = lines_fixture();
        commit(&fx.path, "lower", "starting version\n", "Start");
        let (a, a_ws, first) = below(&fx, "lower");
        let (b, b_ws, _) = above(&fx, &first, "middle");
        git(&fx.path, &["rm", "-q", "lower"]);
        git(&fx.path, &["commit", "-qm", "Delete lower"]);
        change(&fx.path, &["restack", &a], 0);
        let before = [&a_ws, &b_ws].map(|ws| git(ws, &["rev-parse", "HEAD"]));
        change(&fx.path, &["resolve", &a], 0);
        std::fs::write(a_ws.join("lower"), "solved\n").unwrap();
        let args = ["resolve", &a, "--done", "lower"];
        if race {
            let bin = crate::common::tempdir();
            let hook = format!(
                "if test \"$PWD\" = '{}'; then echo 'late work' > middle; fi",
                b_ws.display()
            );
            let path = fake_git_wrapping(bin.path(), "ls-files", "", &hook);
            let stop = json_with_path(&fx.path, &args, &path, 1);
            assert_eq!(stop["error"]["code"], "uncommitted-work", "{stop}");
            assert_eq!(
                std::fs::read_to_string(b_ws.join("middle")).unwrap(),
                "late work\n"
            );
            std::fs::write(b_ws.join("middle"), "middle\n").unwrap();
        } else {
            assert!(!b_ws.join("lower").exists());
            std::fs::write(fx.path.join(".git/info/exclude"), "lower\n").unwrap();
            std::fs::write(b_ws.join("lower"), "ignored work\n").unwrap();
            let stop = change(&fx.path, &args, 1);
            assert_eq!(stop["error"]["code"], "ignored-in-the-way", "{stop}");
            assert_eq!(
                std::fs::read_to_string(b_ws.join("lower")).unwrap(),
                "ignored work\n"
            );
            std::fs::rename(b_ws.join("lower"), fx.path.join("kept-lower")).unwrap();
        }
        for (index, id) in [&a, &b].iter().enumerate() {
            assert_eq!(
                git(
                    &fx.path,
                    &["rev-parse", &format!("refs/stw/changes/{id}/head")]
                ),
                before[index]
            );
        }
        change(&fx.path, &args, 0);
        assert_eq!(git(&b_ws, &["show", "HEAD:lower"]), "solved");
    }
}

#[test]
fn restack_done_after_undo_uses_the_inputs_of_the_restored_boundary() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "middle");
    commit(&fx.path, "lower", "different\n", "Upstream");
    change(&fx.path, &["restack", &a], 0);
    for file in ["left", "right"] {
        commit(&b_ws, file, "from B\n", file);
        commit(&a_ws, file, "from A\n", file);
    }
    change(&b_ws, &["save", &b], 0);
    change(&a_ws, &["save", &a], 0);
    change(&fx.path, &["resolve", &a], 0);
    super::change_resolve::solve(&a_ws, "lower", "lower solution\n");
    change(&fx.path, &["resolve", &a, "--done"], 0);
    for file in ["left", "right"] {
        change(&fx.path, &["resolve", &b], 0);
        super::change_resolve::solve(&b_ws, file, "first answer\n");
        change(&fx.path, &["resolve", &b, "--done"], 0);
    }
    assert_eq!(git(&b_ws, &["show", "HEAD:right"]), "first answer");
    let undo = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&b_ws)
        .arg("undo")
        .output()
        .unwrap();
    assert!(undo.status.success(), "{undo:?}");
    assert_eq!(git(&b_ws, &["show", "HEAD:left"]), "first answer");
    assert!(git(&b_ws, &["show", "HEAD:right"]).contains("STW conflict"));
    change(&fx.path, &["resolve", &b], 0);
    super::change_resolve::solve(&b_ws, "right", "second answer\n");
    let done = change(&fx.path, &["resolve", &b, "--done"], 0);
    assert!(
        done["data"]["items"][0]["changes"][0]["next_conflict"].is_null(),
        "{done}"
    );
    assert_eq!(git(&b_ws, &["show", "HEAD:left"]), "first answer");
    assert_eq!(git(&b_ws, &["show", "HEAD:right"]), "second answer");
}

#[test]
fn restack_done_resolves_a_conflict_in_saved_work_and_retains_the_clean_suffix() {
    for (own, later) in [(false, false), (true, false), (true, true), (false, true)] {
        let fx = lines_fixture();
        let (a, a_ws, first) = below(&fx, "lower");
        let (b, b_ws, next) = above(&fx, &first, "middle");
        let (c, c_ws, _) = above(&fx, &next, "upper");
        commit(&fx.path, "lower", "different\n", "Upstream");
        if own {
            commit(&fx.path, "middle", "other\n", "Also upstream");
        }
        change(&fx.path, &["restack", &a], 0);
        commit(&b_ws, "shared", "from B\n", "Later in B");
        if later {
            commit(&b_ws, "another", "kept\n", "Above the conflict");
        }
        change(&b_ws, &["save", &b], 0);
        commit(&a_ws, "shared", "from A\n", "Later in A");
        change(&a_ws, &["save", &a], 0);
        change(&fx.path, &["resolve", &c], 0);
        super::change_resolve::solve(&a_ws, "lower", "lower solution\n");
        let first = change(&fx.path, &["resolve", &a, "--done"], 0);
        assert_eq!(
            first["data"]["items"][0]["changes"][0]["next_conflict"]["change"], b,
            "{first}"
        );
        if own {
            change(&fx.path, &["resolve", &b], 0);
            super::change_resolve::solve(&b_ws, "middle", "middle solution\n");
            change(&fx.path, &["resolve", &b, "--done"], 0);
        }
        let amend = later && !own;
        if amend {
            // A clean suffix stays above the boundary and can be amended
            // independently without rewriting the newly recorded conflict.
            std::fs::write(b_ws.join("another"), "edited later\n").unwrap();
            git(&b_ws, &["commit", "-qa", "--amend", "--no-edit"]);
            change(&b_ws, &["save", &b], 0);
        }
        let opened = change(&fx.path, &["resolve", if amend { &b } else { &c }], 0);
        assert_eq!(
            opened["data"]["items"][0]["changes"][0]["change"], b,
            "{opened}"
        );
        super::change_resolve::solve(&b_ws, "shared", "both\n");
        let done = change(&fx.path, &["resolve", &b, "--done"], 0);
        assert!(
            done["data"]["items"][0]["changes"][0]["next_conflict"].is_null(),
            "{done}"
        );
        let mut updated = vec![&b_ws];
        if !amend {
            updated.push(&c_ws);
        }
        for ws in updated {
            assert_eq!(git(ws, &["show", "HEAD:shared"]), "both");
            assert_eq!(git(ws, &["show", "HEAD:lower"]), "lower solution");
            if own {
                assert_eq!(git(ws, &["show", "HEAD:middle"]), "middle solution");
            }
            if later {
                assert_eq!(
                    git(ws, &["show", "HEAD:another"]),
                    if amend { "edited later" } else { "kept" }
                );
            }
        }
        if later {
            assert_eq!(
                git(&b_ws, &["log", "-1", "--format=%s"]),
                "Above the conflict"
            );
        }
        if amend {
            // C still points at the previous stand, as the amendment broke the line.
            assert_eq!(git(&c_ws, &["show", "HEAD:another"]), "kept");
        } else {
            assert_eq!(
                git(&c_ws, &["rev-parse", "HEAD^"]),
                git(&b_ws, &["rev-parse", "HEAD"])
            );
        }
    }
}

#[test]
fn restack_done_keeps_the_saved_tail_through_two_lower_solutions_and_the_middle_solution() {
    for hand in [false, true] {
        let fx = lines_fixture();
        let (a, a_ws, _) = below(&fx, "lower");
        let first = commit(&a_ws, "second", "work\n", "Lower two");
        change(&a_ws, &["save", &a], 0);
        let (b, b_ws, next) = above(&fx, &first, "middle");
        let (c, c_ws, _) = above(&fx, &next, "upper");
        for file in ["lower", "second", "middle"] {
            commit(&fx.path, file, "different\n", "Upstream");
        }
        change(&fx.path, &["restack", &a], 0);
        if hand {
            std::fs::write(b_ws.join("middle"), "own solution\n").unwrap();
        }
        commit(&b_ws, "later", "saved work\n", "Keep this work");
        change(&b_ws, &["save", &b], 0);
        if hand {
            // A refusal cannot propagate B into C. Give C its own copy
            // as well and require that both exact stands survive.
            std::fs::write(c_ws.join("middle"), "own solution\n").unwrap();
            commit(&c_ws, "later", "saved work\n", "Keep the upper work");
            change(&c_ws, &["save", &c], 0);
            for ws in [&b_ws, &c_ws] {
                assert_eq!(git(ws, &["show", "HEAD:later"]), "saved work");
                assert_eq!(git(ws, &["show", "HEAD:middle"]), "own solution");
            }
        }
        let saved = git(&b_ws, &["rev-parse", "HEAD"]);
        let saved_above = git(&c_ws, &["rev-parse", "HEAD"]);
        if hand {
            // D-10 forbids replaying work over the marker file it edited.
            // Stop before re-creating even the first marker, protecting the
            // exact stand, its subject, the correction and the upper work.
            let before = git(&a_ws, &["rev-parse", "HEAD"]);
            let opened = change(&fx.path, &["resolve", &c], 0);
            assert_eq!(opened["data"]["items"][0]["changes"][0]["change"], a);
            super::change_resolve::solve(&a_ws, "lower", "solved below\n");
            let refused = change(&fx.path, &["resolve", &a, "--done"], 1);
            assert_eq!(
                refused["error"]["code"], "resolve-later-commit",
                "{refused}"
            );
            assert!(
                refused["error"]["message"].as_str().unwrap().contains(&b),
                "{refused}"
            );
            assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), saved);
            assert_eq!(git(&c_ws, &["rev-parse", "HEAD"]), saved_above);
            change(&fx.path, &["resolve", &a, "--abort"], 0);
            assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), before);
            for ws in [&b_ws, &c_ws] {
                assert_eq!(git(ws, &["show", "HEAD:later"]), "saved work");
                assert_eq!(git(ws, &["show", "HEAD:middle"]), "own solution");
            }
            assert_eq!(git(&b_ws, &["log", "-1", "--format=%s"]), "Keep this work");
            assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), saved);
            assert_eq!(git(&c_ws, &["rev-parse", "HEAD"]), saved_above);
            let message = refused["error"]["message"].as_str().unwrap();
            assert!(
                message.contains("replace") && message.contains(&saved),
                "{refused}"
            );
            assert!(
                message.contains("save") && message.contains("restore"),
                "{refused}"
            );
            assert!(
                message.contains("git commit --amend")
                    && message.contains("git restore --source=HEAD^"),
                "{refused}"
            );
            // Restore the marker in the replacement, then recover the edit
            // from the original commit after solving both lower conflicts.
            for (ws, id) in [(&b_ws, &b), (&c_ws, &c)] {
                git(
                    ws,
                    &[
                        "restore",
                        "--source=HEAD^",
                        "--staged",
                        "--worktree",
                        "--",
                        "middle",
                    ],
                );
                git(ws, &["commit", "--amend", "--no-edit"]);
                change(ws, &["save", id], 0);
            }
            for file in ["lower", "second"] {
                change(&fx.path, &["resolve", &a], 0);
                super::change_resolve::solve(&a_ws, file, "solved below\n");
                change(&fx.path, &["resolve", &a, "--done"], 0);
            }
            change(&fx.path, &["resolve", &b], 0);
            git(&b_ws, &["restore", "--source", &saved, "--", "middle"]);
            change(&fx.path, &["resolve", &b, "--done"], 0);
            assert_eq!(git(&b_ws, &["show", "HEAD:middle"]), "own solution");
            assert_eq!(git(&b_ws, &["show", "HEAD:later"]), "saved work");
            continue;
        }
        for file in ["lower", "second"] {
            let opened = change(&fx.path, &["resolve", &c], 0);
            assert_eq!(
                opened["data"]["items"][0]["changes"][0]["change"], a,
                "{opened}"
            );
            super::change_resolve::solve(&a_ws, file, "solved below\n");
            change(&fx.path, &["resolve", &a, "--done"], 0);
            for ws in [&b_ws, &c_ws] {
                assert_eq!(git(ws, &["show", "HEAD:later"]), "saved work", "{file}");
            }
        }
        let opened = change(&fx.path, &["resolve", &c], 0);
        assert_eq!(
            opened["data"]["items"][0]["changes"][0]["change"], b,
            "{opened}"
        );
        super::change_resolve::solve(&b_ws, "middle", "solved middle\n");
        let done = change(&fx.path, &["resolve", &b, "--done"], 0);
        assert!(
            done["data"]["items"][0]["changes"][0]["next_conflict"].is_null(),
            "{done}"
        );
        for (id, ws) in [(&b, &b_ws), (&c, &c_ws)] {
            assert_eq!(git(ws, &["show", "HEAD:later"]), "saved work");
            assert_eq!(git(ws, &["show", "HEAD:middle"]), "solved middle");
            let shown = change(&fx.path, &["show", id], 0);
            assert_eq!(
                shown["data"]["change"]["conflicts"]["value"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|file| file["path"].clone())
                    .collect::<Value>(),
                serde_json::json!([]),
                "{shown}"
            );
        }
        assert_eq!(git(&b_ws, &["log", "-1", "--format=%s"]), "Keep this work");
        assert_eq!(
            git(&c_ws, &["rev-parse", "HEAD^"]),
            git(&b_ws, &["rev-parse", "HEAD"])
        );
    }
}

#[test]
fn restack_done_resume_after_the_owners_checkout_agrees_with_save_and_undo() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (_b, b_ws, _) = above(&fx, &first, "middle");
    commit(&fx.path, "lower", "different\n", "Upstream");
    change(&fx.path, &["restack", &a], 0);
    let initial = git(&a_ws, &["rev-parse", "HEAD^{tree}"]);
    change(&fx.path, &["resolve", &a], 0);
    super::change_resolve::solve(&a_ws, "lower", "solved\n");
    let killed = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "resolve-after-owner-checkout")
        .args(["change", "resolve", &a, "--done"])
        .output()
        .unwrap();
    assert_eq!(killed.status.code(), None, "{killed:?}");
    let done = change(&fx.path, &["resolve", &a], 0);
    assert_eq!(git(&a_ws, &["show", "HEAD:lower"]), "solved");
    assert_eq!(git(&b_ws, &["show", "HEAD:lower"]), "solved");
    change(&a_ws, &["save", &a], 0);
    let operation = done["operation"].as_str().unwrap();
    run(&fx.path, "terra-1", &["undo", operation], 0);
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD^{tree}"]), initial);
    assert_eq!(
        git(&b_ws, &["show", "HEAD^:lower"]),
        git(&a_ws, &["show", "HEAD:lower"])
    );
    let shown = change(&fx.path, &["show", &a], 0);
    assert_eq!(
        shown["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!(["lower"]),
        "{shown}"
    );
}

#[test]
fn restack_done_and_its_retry_point_at_the_open_owner_when_a_checkout_fails() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "middle");
    commit(&fx.path, "lower", "different\n", "Upstream");
    change(&fx.path, &["restack", &b], 0);
    change(&fx.path, &["resolve", &b], 0);
    super::change_resolve::solve(&a_ws, "lower", "solved\n");
    let bin = tempfile::tempdir().unwrap();
    let path = super::change::fake_git(
        bin.path(),
        r#"
case "$*" in
    *"reset --keep --quiet "*) exit 1 ;;
esac"#,
    );
    for args in [
        vec!["resolve", a.as_str(), "--done"],
        vec!["resolve", a.as_str()],
    ] {
        let stopped = super::change::json_with_path(&fx.path, &args, &path, 1);
        assert_eq!(stopped["error"]["code"], "restack-checkout", "{stopped}");
        assert_eq!(
            stopped["error"]["next"][0]["command"],
            format!("stw change resolve {a}"),
            "{stopped}"
        );
    }
    let done = change(&fx.path, &["resolve", &a], 0);
    assert_eq!(git(&b_ws, &["show", "HEAD:lower"]), "solved");
    run(
        &fx.path,
        "terra-1",
        &["undo", done["operation"].as_str().unwrap()],
        0,
    );
    assert!(git(&a_ws, &["show", "HEAD:lower"]).contains("<<<<<<<"));
}

#[test]
fn restack_done_resume_checks_the_refs_heads_and_files_before_the_first_checkout() {
    for case in [
        "stage",
        "editing",
        "upper",
        "head",
        "stand",
        "owner",
        "local-size",
        "meta-size",
        "journal",
    ] {
        let fx = lines_fixture();
        let (a, a_ws, first) = below(&fx, "lower");
        let (b, b_ws, next) = above(&fx, &first, "middle");
        let (c, c_ws, _) = above(&fx, &next, "upper");
        commit(&fx.path, "lower", "different\n", "Upstream");
        change(&fx.path, &["restack", &c], 0);
        let before = [&a_ws, &b_ws, &c_ws].map(|ws| git(ws, &["rev-parse", "HEAD"]));
        change(&fx.path, &["resolve", &a], 0);
        super::change_resolve::solve(&a_ws, "lower", "solved\n");
        let stop = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_UNDO_KILL_AT", "run-after-refs")
            .args(["change", "resolve", &a, "--done"])
            .output()
            .unwrap();
        assert_eq!(stop.status.code(), None, "{stop:?}");
        let live = format!(
            "refs/stw/changes/{}/head",
            if case == "owner" { &a } else { &c }
        );
        let meta_ref = format!("refs/stw/changes/{}/meta", if case == "owner" { &a } else { &c });
        let original_meta = git(&fx.path, &["rev-parse", &meta_ref]);
        let after = git(&fx.path, &["rev-parse", &live]);
        let upper_after = git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/changes/{c}/head")],
        );
        let old_owner = git(&a_ws, &["rev-parse", "HEAD"]);
        let ws_heads = || [&a_ws, &b_ws, &c_ws].map(|ws| git(ws, &["rev-parse", "HEAD"]));
        let mut journal_backup = None;
        let next = match case {
            "stage" => {
                std::fs::write(a_ws.join("lines.txt"), "in the index\n").unwrap();
                git(&a_ws, &["add", "lines.txt"]);
                std::fs::write(a_ws.join("lines.txt"), "beside the index\n").unwrap();
                Some("resolve-staged")
            }
            "editing" => {
                std::fs::write(a_ws.join("lower"), "edited after the stop\n").unwrap();
                None
            }
            "local-size" => {
                let path = fx.path.join(format!(".git/stw/changes/{b}.json"));
                let mut bytes = std::fs::read(&path).unwrap();
                bytes.extend(vec![b' '; 65536]);
                std::fs::write(path, bytes).unwrap();
                None
            }
            "meta-size" => {
                let name = format!("refs/stw/changes/{b}/meta");
                let previous = git(&fx.path, &["rev-parse", &name]);
                let data = git(&fx.path, &["cat-file", "blob", &name]);
                let path = fx.path.join("padded-meta.json");
                std::fs::write(&path, format!("{data}{}", " ".repeat(1 << 20))).unwrap();
                let blob = git(&fx.path, &["hash-object", "-w", path.to_str().unwrap()]);
                git(&fx.path, &["update-ref", &name, &blob, &previous]);
                std::fs::remove_file(path).unwrap();
                None
            }
            "journal" => {
                let name = format!("refs/stw/changes/{b}/meta");
                let previous = git(&fx.path, &["rev-parse", &name]);
                let data = git(&fx.path, &["cat-file", "blob", &name]);
                let mut doc: Value = serde_json::from_str(&data).unwrap();
                let edge = doc["facts"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .rev()
                    .find(|fact| fact["k"] == "edge")
                    .unwrap();
                edge["stack"] = serde_json::json!("resolve-mismatched");
                let path = fx.path.join("other-operation.json");
                std::fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
                let blob = git(&fx.path, &["hash-object", "-w", path.to_str().unwrap()]);
                git(&fx.path, &["update-ref", &name, &blob, &previous]);
                std::fs::remove_file(path).unwrap();
                journal_backup = Some((name, previous, blob));
                Some("stack-moved")
            }
            "upper" => {
                std::fs::write(c_ws.join("upper"), "unrecorded\n").unwrap();
                Some("uncommitted-work")
            }
            "head" => {
                git(&c_ws, &["checkout", "-q", "--detach", "HEAD^"]);
                Some("stack-moved")
            }
            _ => {
                let mut meta: Value = serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta_ref])).unwrap();
                let number = meta["facts"].as_array().unwrap().iter().filter_map(|fact| fact["number"].as_u64()).max().unwrap() + 1;
                let old_head = if case == "owner" { &before[0] } else { &before[2] };
                meta["facts"].as_array_mut().unwrap().push(serde_json::json!({"k":"patch-set","number":number,"head":old_head}));
                meta["current"] = serde_json::json!(number);
                let file = fx.path.join(".git/stack-stand-meta.json");
                std::fs::write(&file, serde_json::to_vec(&meta).unwrap()).unwrap();
                let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
                git(&fx.path, &["update-ref", &meta_ref, &blob]);
                git(
                    &fx.path,
                    &[
                        "update-ref",
                        &live,
                        if case == "owner" {
                            &before[0]
                        } else {
                            &before[2]
                        },
                    ],
                );
                Some("stack-moved")
            }
        };
        if let Some(code) = next {
            let at = ws_heads();
            let refs = [&a, &b, &c].map(|id| {
                git(
                    &fx.path,
                    &["rev-parse", &format!("refs/stw/changes/{id}/head")],
                )
            });
            let metas = [&a, &b, &c].map(|id| {
                git(
                    &fx.path,
                    &["rev-parse", &format!("refs/stw/changes/{id}/meta")],
                )
            });
            let stopped = change(&fx.path, &["resolve", &a], 2);
            assert_eq!(stopped["error"]["code"], code, "{case} {stopped}");
            assert_eq!(ws_heads(), at, "{case}");
            assert_eq!(
                [&a, &b, &c].map(|id| git(
                    &fx.path,
                    &["rev-parse", &format!("refs/stw/changes/{id}/head")]
                )),
                refs,
                "{case}"
            );
            assert_eq!(
                [&a, &b, &c].map(|id| git(
                    &fx.path,
                    &["rev-parse", &format!("refs/stw/changes/{id}/meta")]
                )),
                metas,
                "{case}"
            );
            match case {
                "stage" => {
                    assert_eq!(git(&a_ws, &["show", ":lines.txt"]), "in the index");
                    assert_eq!(
                        std::fs::read_to_string(a_ws.join("lines.txt")).unwrap(),
                        "beside the index\n"
                    );
                    std::fs::write(a_ws.join("lines.txt"), "in the index\n").unwrap();
                }
                "upper" => {
                    assert_eq!(
                        std::fs::read_to_string(c_ws.join("upper")).unwrap(),
                        "unrecorded\n"
                    );
                    std::fs::write(c_ws.join("upper"), "upper\n").unwrap();
                }
                "head" => {
                    git(&c_ws, &["checkout", "-q", "--detach", &before[2]]);
                }
                "journal" => {
                    let (name, previous, blob) = journal_backup.as_ref().unwrap();
                    git(&fx.path, &["update-ref", name, previous, blob]);
                }
                _ => {
                    git(&fx.path, &["update-ref", &meta_ref, &original_meta]);
                    git(&fx.path, &["update-ref", &live, &after]);
                }
            }
        }
        let done = change(&fx.path, &["resolve", &a], 0);
        if case == "editing" {
            let kept = done["data"]["items"][0]["changes"][0]["kept"]
                .as_str()
                .unwrap_or_else(|| panic!("{done}"));
            assert_eq!(
                git(&fx.path, &["show", &format!("{kept}:lower")]),
                "edited after the stop"
            );
            let refs = git(
                &fx.path,
                &[
                    "for-each-ref",
                    "--format=%(objectname)",
                    &format!("refs/stw/resolve-backup/{a}/"),
                ],
            );
            assert!(refs.lines().any(|id| id == kept), "{done}");
        }
        if case == "stage" {
            assert_eq!(
                std::fs::read_to_string(a_ws.join("lines.txt")).unwrap(),
                "in the index\n"
            );
        }
        assert_ne!(git(&a_ws, &["rev-parse", "HEAD"]), old_owner);
        for ws in [&a_ws, &b_ws, &c_ws] {
            assert_eq!(git(ws, &["show", "HEAD:lower"]), "solved", "{case}");
        }
        assert_eq!(git(&c_ws, &["rev-parse", "HEAD"]), upper_after, "{case}");
    }
}

#[test]
fn restack_done_finishes_the_other_worktree_before_clearing_the_owners_note() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "middle");
    commit(&fx.path, "lower", "different\n", "Upstream");
    change(&fx.path, &["restack", &a], 0);
    change(&fx.path, &["resolve", &b], 0);
    super::change_resolve::solve(&a_ws, "lower", "solved\n");
    let stop = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "run-after-refs")
        .args(["change", "resolve", &a, "--done"])
        .output()
        .unwrap();
    assert_eq!(stop.status.code(), None);
    let initial = git(&a_ws, &["rev-parse", "HEAD"]);
    let bin = tempfile::tempdir().unwrap();
    let failure = format!(
        r#"
case "$*" in
    *"reset --keep --quiet "*) if test "$PWD" = '{}'; then exit 1; fi ;;
esac"#,
        b_ws.display()
    );
    let path = super::change::fake_git(bin.path(), &failure);
    let refused = super::change::json_with_path(&fx.path, &["resolve", &a], &path, 1);
    assert_eq!(
        refused["error"]["next"][0]["command"],
        format!("stw change resolve {a}")
    );
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), initial);
    let done = change(&fx.path, &["resolve", &a], 0);
    assert_eq!(git(&b_ws, &["show", "HEAD:lower"]), "solved", "{done}");
}

#[test]
fn current_patch_set_follows_restack_undo_and_redo() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "upper");
    advance(&fx, "upstream", "one\n");
    let check = |number: usize| {
        for (id, ws) in [(&a, &a_ws), (&b, &b_ws)] {
            let doc = change(&fx.path, &["show", id], 0);
            let row = &doc["data"]["change"];
            assert_eq!(row["current"], format!("{id}/{number}"), "{doc}");
            assert_eq!(row["head"], git(ws, &["rev-parse", "HEAD"]), "{doc}");
            assert_eq!(row["patch_sets"][number - 1]["head"], row["head"], "{doc}");
        }
    };
    check(1);
    let moved = change(&fx.path, &["restack", &b], 0);
    check(2);
    run(
        &fx.path,
        "terra-1",
        &["undo", moved["operation"].as_str().unwrap()],
        0,
    );
    check(3);
    run(&fx.path, "terra-1", &["redo"], 0);
    check(4);
}

#[test]
fn undo_autostash_reconnects_the_stack_and_preserves_each_layer() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "upper");
    advance(&fx, "upstream", "one\n");
    std::fs::write(a_ws.join("lower"), "staged\n").unwrap();
    git(&a_ws, &["add", "lower"]);
    std::fs::write(a_ws.join("lines.txt"), "unstaged\n").unwrap();
    std::fs::write(a_ws.join("loose"), "untracked\n").unwrap();
    std::fs::write(b_ws.join("upper"), "edited\n").unwrap();
    let layers = || {
        [&a_ws, &b_ws].map(|ws| {
            [
                git(ws, &["diff", "--cached"]),
                git(ws, &["diff"]),
                git(ws, &["status", "--porcelain"]),
            ]
        })
    };
    let before = layers();
    let moved = change(&fx.path, &["restack", &b, "--autostash"], 0);
    run(
        &fx.path,
        "terra-1",
        &["undo", moved["operation"].as_str().unwrap(), "--autostash"],
        0,
    );
    assert_eq!(layers(), before);
    assert_eq!(
        std::fs::read_to_string(a_ws.join("loose")).unwrap(),
        "untracked\n"
    );
    let restored = git(&a_ws, &["rev-parse", "HEAD"]);
    assert_ne!(restored, first);
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD^"]), restored);
    assert_eq!(
        change(&fx.path, &["restack", &a, "--dry-run", "--autostash"], 0)["stack"],
        serde_json::json!([a, b])
    );
}

#[test]
fn undo_autostash_names_each_stack_pin_when_finishing_after_the_ref_transaction() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "upper");
    commit(&fx.path, "new-target", "target\n", "Upstream");
    let moved = change(&fx.path, &["restack", &a], 0);
    let operation = moved["operation"].as_str().unwrap();
    for (ws, path) in [(&a_ws, "lower"), (&b_ws, "upper")] {
        std::fs::write(ws.join(path), "edit\n").unwrap();
    }
    let stopped = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "run-after-refs")
        .env("STW_AGENT", "terra-1")
        .args(["undo", operation, "--autostash"])
        .output()
        .unwrap();
    assert!(stopped.status.code().is_none(), "{stopped:?}");
    let done = run(&fx.path, "terra-1", &["undo"], 0);
    let kept = done["data"]["items"][0]["autostash"]
        .as_array()
        .unwrap_or_else(|| panic!("{done}"));
    assert_eq!(kept.len(), 2);
    for id in [&a, &b] {
        let row = kept.iter().find(|row| row["id"] == *id).unwrap();
        let pin = row["kept"].as_str().unwrap();
        assert!(
            done["next"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["command"]
                    .as_str()
                    .is_some_and(|command| command.ends_with(pin))),
            "{done}"
        );
    }
}

#[test]
fn restack_autostash_pins_both_worktrees_across_an_interruption_and_undo() {
    for point in ["autostash-before-publish", "autostash-after-publish"] {
        let fx = lines_fixture();
        let (a, a_ws, first) = below(&fx, "lower");
        let (b, b_ws, second) = above(&fx, &first, "upper");
        commit(
            &fx.path,
            "advance",
            "upstream
",
            "Upstream",
        );
        for (dir, file) in [(&a_ws, "lower"), (&b_ws, "upper")] {
            std::fs::write(
                dir.join(file),
                "staged
",
            )
            .unwrap();
            git(dir, &["add", file]);
            std::fs::write(
                dir.join(file),
                "unstaged
",
            )
            .unwrap();
        }
        let stopped = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_UNDO_KILL_AT", point)
            .env("STW_ACTOR", "script")
            .args(["change", "restack", &a, "--autostash"])
            .output()
            .unwrap();
        assert_eq!(stopped.status.code(), None, "{stopped:?}");
        let after = point == "autostash-after-publish";
        let pins = git(
            &fx.path,
            &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"],
        );
        assert_eq!(pins.lines().count(), 2);
        for (id, dir, file, base) in [(&a, &a_ws, "lower", &first), (&b, &b_ws, "upper", &second)] {
            let pin = pins
                .lines()
                .find(|line| line.starts_with(&format!("refs/stw/autostash/{id}/")))
                .unwrap();
            assert_eq!(git(dir, &["rev-parse", &format!("{pin}^1")]), *base);
            assert_eq!(git(dir, &["show", &format!("{pin}^2:{file}")]), "staged");
            assert_eq!(git(dir, &["show", &format!("{pin}:{file}")]), "unstaged");
            assert_eq!(git(dir, &["rev-parse", "HEAD"]) != *base, after);
        }
        if after {
            run(&fx.path, "terra-1", &["undo"], 0);
            for (dir, base) in [(&a_ws, &first), (&b_ws, &second)] {
                assert_eq!(
                    git(dir, &["rev-parse", "HEAD^{tree}"]),
                    git(dir, &["rev-parse", &format!("{base}^{{tree}}")])
                );
            }
        }
        assert_eq!(
            git(
                &fx.path,
                &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"]
            ),
            pins
        );
    }
}

#[test]
fn restack_autostash_rechecks_untracked_files_under_lock() {
    late_obstruction("autostash-before-recheck", true)
}

#[test]
fn restack_autostash_rechecks_untracked_files_after_parking() {
    late_obstruction("autostash-before-publish", true)
}

#[test]
fn restack_autostash_rechecks_an_untracked_only_worktree_before_publish() {
    late_obstruction("autostash-before-publish", false)
}

fn late_obstruction(point: &str, tracked: bool) {
    let fx = lines_fixture();
    let (_a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, second) = above(&fx, &first, "upper");
    commit(&fx.path, "incoming", "target\n", "Upstream");
    if tracked {
        std::fs::write(a_ws.join("lower"), "edited\n").unwrap();
    }
    let wait = fx.path.join("release");
    let process = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        // A refusal from the final check alone would miss the earlier race.
        .env(
            "STW_UNDO_KILL_AT",
            if point == "autostash-before-recheck" {
                "autostash-before-clean"
            } else {
                "unused"
            },
        )
        .env("STW_UNDO_PAUSE_AT", point)
        .env("STW_UNDO_PAUSE_FILE", &wait)
        .env("STW_ACTOR", "script")
        .args(["change", "restack", &b, "--autostash", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let marker = wait.with_extension("reached");
    let start = std::time::Instant::now();
    while !marker.exists() && start.elapsed() < std::time::Duration::from_secs(20) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if point == "autostash-before-publish" {
        assert_eq!(
            std::fs::read_to_string(a_ws.join("lower")).unwrap(),
            "lower\n"
        );
    }
    std::fs::write(b_ws.join("incoming"), "later\n").unwrap();
    std::fs::write(wait, "").unwrap();
    let out = process.wait_with_output().unwrap();
    assert!(marker.exists(), "{out:?}");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["error"]["code"], "untracked-in-the-way", "{report}");
    assert_eq!(git(&a_ws, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&b_ws, &["rev-parse", "HEAD"]), second);
    assert_eq!(
        std::fs::read_to_string(b_ws.join("incoming")).unwrap(),
        "later\n"
    );
    assert_eq!(
        std::fs::read_to_string(a_ws.join("lower")).unwrap(),
        if tracked { "edited\n" } else { "lower\n" }
    );

    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/autostash/"]), "");
}

#[test]
fn autostash_saves_the_commit_below_both_edit_layers_before_replay() {
    for command in ["restack", "rebase"] {
        let fx = lines_fixture();
        let (id, ws, _) = below(&fx, "lower");
        let saved = commit(&ws, "later", "saved\n", "Later");
        commit(&fx.path, "incoming", "target\n", "Upstream");
        std::fs::write(ws.join("lower"), "staged\n").unwrap();
        git(&ws, &["add", "lower"]);
        std::fs::write(ws.join("lower"), "edited\n").unwrap();
        change(&fx.path, &[command, &id, "--autostash"], 0);
        assert_eq!(git(&ws, &["show", ":lower"]), "staged");
        assert_eq!(
            std::fs::read_to_string(ws.join("lower")).unwrap(),
            "edited\n"
        );
        assert_eq!(git(&ws, &["show", "HEAD:later"]), "saved");
        git(
            &ws,
            &[
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                "lower",
            ],
        );
        if command == "restack" {
            run(&fx.path, "terra-1", &["undo"], 0);
        } else {
            let undone = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
                .current_dir(&ws)
                .arg("undo")
                .output()
                .unwrap();
            assert!(undone.status.success(), "{undone:?}");
        }
        assert_eq!(
            git(&ws, &["rev-parse", "HEAD^{tree}"]),
            git(&ws, &["rev-parse", &format!("{saved}^{{tree}}")])
        );
    }
}

#[test]
fn restack_autostash_refuses_a_staged_addition_deleted_on_disk_before_cleaning() {
    let fx = lines_fixture();
    let (a, ws, first) = below(&fx, "lower");
    commit(&fx.path, "incoming", "target\n", "Upstream");
    std::fs::write(ws.join("n"), "new\n").unwrap();
    git(&ws, &["add", "n"]);
    std::fs::remove_file(ws.join("n")).unwrap();
    let refused = change(&fx.path, &["restack", &a, "--autostash"], 1);
    assert_eq!(refused["error"]["code"], "autostash-unsupported");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&ws, &["show", ":n"]), "new");
    assert!(!ws.join("n").exists());
}

#[test]
fn restack_autostash_local_edit_between_pin_and_clean_is_not_discarded() {
    exercise_park("autostash-before-clean");
}
#[test]
fn restack_autostash_publish_failure_returns_both_layers_to_every_clean_worktree() {
    exercise_park("autostash-before-publish");
}
#[cfg(unix)]
#[test]
fn restack_autostash_ctrl_c_returns_the_edits() {
    exercise_park("interrupt");
}

#[test]
fn restack_autostash_an_edit_while_parked_keeps_the_original_pin() {
    exercise_park("concurrent");
}

#[test]
fn restack_autostash_a_conflict_on_the_moved_head_keeps_both_pins_without_markers() {
    exercise_park("conflict");
}

fn exercise_park(case: &str) {
    let fx = lines_fixture();
    let (a, wa, first) = below(&fx, "lower");
    let (_, wb, second) = above(&fx, &first, "upper");
    commit(&fx.path, "incoming", "target\n", "Upstream");
    for (ws, path) in [(&wa, "lower"), (&wb, "upper")] {
        std::fs::write(ws.join(path), "stage\n").unwrap();
        git(ws, &["add", path]);
        std::fs::write(ws.join(path), "edit\n").unwrap();
    }
    if case == "conflict" {
        commit(&fx.path, "lines.txt", "upstream\n", "Replace lines");
        std::fs::write(wa.join("lines.txt"), "local\n").unwrap();
    }
    let wait = fx.path.join("release");
    let before = case == "autostash-before-clean";
    let child = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env(
            "STW_UNDO_PAUSE_AT",
            if before {
                case
            } else {
                "autostash-before-publish"
            },
        )
        .env("STW_UNDO_PAUSE_FILE", &wait)
        .env("STW_ACTOR", "script")
        .args(["change", "restack", &a, "--autostash", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while !wait.with_extension("reached").exists()
        && start.elapsed() < std::time::Duration::from_secs(20)
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(wait.with_extension("reached").exists());
    if case == "concurrent" {
        std::fs::write(wa.join("lower"), "later\n").unwrap();
    }
    if before {
        std::fs::write(wa.join("lower"), "changed during parking\n").unwrap();
    } else if case == "interrupt" {
        #[cfg(unix)]
        assert!(std::process::Command::new("kill")
            .args(["-INT", &child.id().to_string()])
            .status()
            .unwrap()
            .success());
    } else {
        std::fs::write(
            std::path::PathBuf::from(git(&wb, &["rev-parse", "--absolute-git-dir"]))
                .join("index.lock"),
            "busy",
        )
        .unwrap();
    }
    std::fs::write(wait, "").unwrap();
    let out = child.wait_with_output().unwrap();
    if case == "interrupt" {
        assert!(out.status.success(), "{out:?}");
    } else {
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        // The lower checkout can already have moved when Git finds
        // index.lock at the upper one. Its edits still have to return.
        if before {
            assert_eq!(git(&wa, &["rev-parse", "HEAD"]), first);
        }
        assert_eq!(git(&wb, &["rev-parse", "HEAD"]), second);
    }
    if case == "conflict" {
        assert_ne!(git(&wa, &["rev-parse", "HEAD"]), first);
        assert_eq!(git(&wa, &["ls-files", "--unmerged"]), "");
        assert_eq!(git(&wa, &["status", "--porcelain"]), "");
        assert_eq!(
            std::fs::read_to_string(wa.join("lines.txt")).unwrap(),
            "upstream\n"
        );
        let pins = git(
            &wa,
            &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"],
        );
        assert_eq!(pins.lines().count(), 2, "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        let message = report["error"]["message"].as_str().unwrap();
        for pin in pins.lines() {
            assert!(message.contains(pin), "{report}");
            let path = if pin.contains(&format!("/{a}/")) {
                "lower"
            } else {
                "upper"
            };
            let command = message
                .split('`')
                .find(|part| part.starts_with("stw change recover ") && part.contains(pin))
                .unwrap();
            assert!(command.ends_with(pin), "{command}");
            let cwd = fx.path.join(format!("rescue '{path}'"));
            std::fs::create_dir(&cwd).unwrap();
            let recovered = super::change::recover_from_line(&cwd, command);
            assert_eq!(git(&recovered, &["show", &format!(":{path}")]), "stage");
            assert_eq!(
                std::fs::read_to_string(recovered.join(path)).unwrap(),
                "edit\n"
            );
            assert_eq!(git(&wa, &["show", &format!("{pin}^2:{path}")]), "stage");
            assert_eq!(git(&wa, &["show", &format!("{pin}:{path}")]), "edit");
        }
        return;
    }
    if case == "concurrent" {
        assert_eq!(
            std::fs::read_to_string(wa.join("lower")).unwrap(),
            "later\n"
        );
        let pin = git(
            &wa,
            &[
                "for-each-ref",
                "--format=%(refname)",
                &format!("refs/stw/autostash/{a}/"),
            ],
        );
        assert_eq!(pin.lines().count(), 1, "{out:?}");
        assert_eq!(git(&wa, &["show", &format!("{pin}^2:lower")]), "stage");
        assert_eq!(git(&wa, &["show", &format!("{pin}:lower")]), "edit");
        return;
    }
    assert_eq!(git(&wa, &["show", ":lower"]), "stage");
    assert_eq!(
        std::fs::read_to_string(wa.join("lower")).unwrap(),
        if before {
            "changed during parking\n"
        } else {
            "edit\n"
        }
    );
    if case == "autostash-before-publish" {
        let pin = git(
            &wb,
            &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"],
        );
        assert_eq!(pin.lines().count(), 1);
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        let next = doc["error"]["next"].as_str().unwrap();
        assert!(next.starts_with("stw undo restack-"), "{doc}");
        let msg = doc["error"]["message"].as_str().unwrap();
        assert!(
            msg.contains("stw change recover ") && msg.contains(&pin) && msg.contains("after undo"),
            "{doc}"
        );
        assert!(String::from_utf8_lossy(&out.stdout).contains(&pin));
        assert_eq!(git(&wb, &["show", &format!("{pin}^2:upper")]), "stage");
        assert_eq!(git(&wb, &["show", &format!("{pin}:upper")]), "edit");
    } else {
        assert_eq!(git(&wb, &["show", ":upper"]), "stage");
        assert_eq!(std::fs::read_to_string(wb.join("upper")).unwrap(), "edit\n");
    }
}
#[test]
fn restack_autostash_checks_unsupported_upper_edits_before_cleaning_the_lower_member() {
    for case in ["gitlink", "folder"] {
        let fx = lines_fixture();
        let (id, wa, first) = below(&fx, "lower");
        let (_, wb, second) = above(&fx, &first, "upper");
        commit(&fx.path, "incoming", "target\n", "Upstream");
        std::fs::write(wa.join("lower"), "staged\n").unwrap();
        git(&wa, &["add", "lower"]);
        std::fs::write(wa.join("lower"), "unstaged\n").unwrap();
        if case == "folder" {
            git(&wb, &["rm", "upper"]);
            std::fs::create_dir(wb.join("upper")).unwrap();
            std::fs::write(wb.join("upper/n"), "new\n").unwrap();
            git(&wb, &["add", "upper/n"]);
        } else {
            git(
                &wb,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("160000,{first},linked"),
                ],
            );
            std::fs::write(wb.join("upper"), "edits\n").unwrap();
        }
        let status = git(&wb, &["status", "--porcelain"]);
        let refused = change(&fx.path, &["restack", &id, "--autostash"], 1);
        assert_eq!(
            refused["error"]["code"], "autostash-unsupported",
            "{refused}"
        );
        assert_eq!(git(&wa, &["show", ":lower"]), "staged");
        assert_eq!(
            std::fs::read_to_string(wa.join("lower")).unwrap(),
            "unstaged\n"
        );
        assert_eq!(git(&wb, &["status", "--porcelain"]), status);
        assert_eq!(git(&wa, &["rev-parse", "HEAD"]), first);
        assert_eq!(git(&wb, &["rev-parse", "HEAD"]), second);
        assert_eq!(git(&wa, &["for-each-ref", "refs/stw/autostash/"]), "");
    }
}

#[test]
fn restack_keeps_a_rename_blocked_by_a_directory_through_replay_and_undo() {
    let fx = lines_fixture();
    let (a, wa) = start(&fx.path);
    git(&wa, &["mv", "lines.txt", "taken"]);
    let own = LINES.replace("l2", "own");
    let first = commit(&wa, "taken", &own, "Rename into taken");
    change(&wa, &["save", &a], 0);
    let (b, wb, old) = above(&fx, &first, "another");
    let upstream = LINES.replace("l2", "upstream");
    commit(&fx.path, "lines.txt", &upstream, "Upstream edit");
    std::fs::create_dir(fx.path.join("taken")).unwrap();
    commit(&fx.path, "taken/leaf", "base file\n", "Add a directory");
    let report = change(&fx.path, &["restack", &b], 0);
    let row = report["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["path"] == "taken")
        .unwrap_or_else(|| panic!("{report}"));
    assert_eq!(row["change"], a);
    let blob = row["own"].as_str().unwrap_or_else(|| panic!("{report}"));
    assert_eq!(git(&fx.path, &["cat-file", "-p", blob]), own.trim_end());
    for ws in [&wa, &wb] {
        assert_eq!(
            std::fs::read_to_string(ws.join("taken/leaf")).unwrap(),
            "base file\n"
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("lines.txt")).unwrap(),
            upstream
        );
        assert_eq!(git(ws, &["status", "--porcelain"]), "");
    }
    assert_eq!(
        std::fs::read_to_string(wb.join("another")).unwrap(),
        "another\n"
    );
    let pins = git(
        &fx.path,
        &["ls-tree", "-r", &format!("refs/stw/data/conflict-pins/{a}")],
    );
    assert!(pins.contains(blob), "{pins}: {blob}");
    change(&fx.path, &["resolve", &b], 0);
    change(&fx.path, &["resolve", &b, "--abort"], 0);
    assert_eq!(git(&wa, &["show", "HEAD:taken/leaf"]), "base file");
    run(
        &fx.path,
        "terra-1",
        &["undo", report["operation"].as_str().unwrap()],
        0,
    );
    for (ws, original) in [(&wa, first), (&wb, old)] {
        assert_eq!(
            git(ws, &["rev-parse", "HEAD^{tree}"]),
            git(ws, &["rev-parse", &format!("{original}^{{tree}}")])
        );
        assert_eq!(std::fs::read_to_string(ws.join("taken")).unwrap(), own);
    }
}

fn landing_order(report: &Value) -> Vec<&str> {
    assert_eq!(report["schema_version"], 5, "{report}");
    assert_eq!(report["command"], "change land", "{report}");
    let [item] = report["data"]["items"].as_array().unwrap().as_slice() else {
        panic!("one repository expected: {report}");
    };
    item["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["change"].as_str().unwrap())
        .collect()
}

#[test]
fn land_stack_preflights_every_review_then_stops_at_the_named_change() {
    let fx = lines_fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&fx.path, &["branch", "-f", "staging", &base]);
    let (a, lower, first) = below_on(&fx, "lower");
    let (b, upper, second) = above(&fx, &first, "middle");
    let (c, _, _) = above(&fx, &second, "higher");
    let args = ["land", &b, "--stack", "--into", TARGET];
    review(&fx.path, "terra-1", &["start", &a], 0);
    vote(&fx, "sol-1", &first, "Code-Review=+2");
    let refused = change(&fx.path, &args, 1);
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), base);
    review(&fx.path, "terra-1", &["start", &b], 0);
    vote(&fx, "sol-1", &second, "Code-Review=+2");
    let refs = git(&fx.path, &["show-ref"]);
    let mut preview = args.to_vec();
    preview.push("--dry-run");
    let plan = change(&fx.path, &preview, 0);
    assert_eq!(landing_order(&plan), [a.as_str(), b.as_str()]);
    assert_eq!(git(&fx.path, &["show-ref"]), refs);
    for (expected_head, expected_target, reason) in [
        (&first, &base, "review-outdated"),
        (&second, &first, "target-outdated"),
    ] {
        let rejected = change(
            &fx.path,
            &[
                "land",
                &b,
                "--stack",
                "--into",
                TARGET,
                "--expect-head",
                expected_head,
                "--expect-target",
                expected_target,
            ],
            1,
        );
        assert_eq!(rejected["error"]["code"], reason);
        assert_eq!(git(&fx.path, &["show-ref"]), refs);
    }
    let landed = change(&upper, &args, 0);
    assert_eq!(git(&lower, &["rev-parse", "HEAD"]), first);
    assert_eq!(git(&upper, &["rev-parse", "HEAD"]), second);
    assert_eq!(landing_order(&landed), landing_order(&plan));
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), second);
    change(&fx.path, &["show", &c], 0);
}

#[test]
fn land_stack_reports_a_late_ref_lock_and_can_resume_after_it_is_released() {
    let fx = lines_fixture();
    git(&fx.path, &["branch", "-f", "staging", "HEAD"]);
    let (a, _, first) = below_on(&fx, "lower");
    let (b, _, second) = above(&fx, &first, "upper");
    for (id, head) in [(&a, &first), (&b, &second)] {
        review(&fx.path, "terra-1", &["start", id], 0);
        vote(&fx, "sol-1", head, "Code-Review=+2");
    }
    let args = ["land", &b, "--stack", "--into", TARGET];
    let lock = fx.path.join(format!(".git/refs/stw/changes/{b}/head.lock"));
    std::fs::write(&lock, "busy").unwrap();
    let failure = change(&fx.path, &args, 1);
    let message = failure["error"]["message"].as_str().unwrap();
    assert!(message.contains(&format!("landed: [{a}]")), "{failure}");
    assert!(message.contains(&format!("pending: [{b}]")), "{failure}");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), first);
    std::fs::remove_file(lock).unwrap();
    let retry = change(&fx.path, &args, 0);
    assert_eq!(landing_order(&retry), [b.as_str()]);
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), second);
}

#[test]
fn land_stack_distinguishes_a_moved_target_from_a_closed_change() {
    let fx = lines_fixture();
    git(&fx.path, &["branch", "-f", "staging", "HEAD"]);
    let (a, _, first) = below_on(&fx, "lower");
    let (b, _, second) = above(&fx, &first, "upper");
    for (id, head) in [(&a, &first), (&b, &second)] {
        review(&fx.path, "terra-1", &["start", id], 0);
        vote(&fx, "sol-1", head, "Code-Review=+2");
    }
    let lock = fx
        .path
        .join(format!(".git/refs/stw/recovery/{a}/head.lock"));
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    std::fs::write(lock, "busy").unwrap();
    let refused = change(&fx.path, &["land", &b, "--stack", "--into", TARGET], 1);
    assert_eq!(refused["error"]["code"], "close-failed");
    let message = refused["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&format!("moved but not closed: [{a}]")),
        "{refused}"
    );
    assert!(message.contains(&format!("pending: [{b}]")), "{refused}");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), first);
}
#[test]
fn land_stack_checked_out_target_previews_then_fast_forwards_files_and_index() {
    let fx = lines_fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (a, _, first) = below(&fx, "lower");
    let (b, _, second) = above(&fx, &first, "upper");
    for (id, head) in [(&a, &first), (&b, &second)] {
        review(&fx.path, "terra-1", &["start", id], 0);
        vote(&fx, "sol-1", head, "Code-Review=+2");
    }
    std::fs::remove_file(fx.path.join("rationale.txt")).unwrap();
    let args = ["land", &b, "--stack"];
    let refs = git(&fx.path, &["show-ref"]);
    let index = std::fs::read(fx.path.join(".git/index")).unwrap();
    let preview = change(&fx.path, &["land", &b, "--stack", "--dry-run"], 0);
    assert_eq!(landing_order(&preview), [a.as_str(), b.as_str()]);
    assert_eq!(git(&fx.path, &["show-ref"]), refs);
    assert_eq!(std::fs::read(fx.path.join(".git/index")).unwrap(), index);
    assert!(!fx.path.join("lower").exists());

    std::fs::write(fx.path.join("upper"), "mine").unwrap();
    let refused = change(&fx.path, &args, 1);
    assert_eq!(refused["error"]["code"], "target-worktree-dirty");
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        std::fs::read_to_string(fx.path.join("upper")).unwrap(),
        "mine"
    );
    std::fs::remove_file(fx.path.join("upper")).unwrap();

    let lock = fx.path.join(format!(".git/refs/stw/changes/{a}/head.lock"));
    std::fs::write(&lock, "busy").unwrap();
    let refusal = change(&fx.path, &args, 1);
    assert_eq!(refusal["error"]["code"], "moved-since");
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), base);
    assert_eq!(git(&fx.path, &["status", "--porcelain"]), "");
    assert!(!fx.path.join("lower").exists());
    std::fs::remove_file(lock).unwrap();

    // A concurrent edit after the exact CLEAR check must still stop the first move.
    let marker = fx.path.join(".git/lease");
    let reached = marker.with_extension("reached");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .arg("change")
        .args(args)
        .arg("--json")
        .env("STW_UNDO_PAUSE_AT", "before-reviewed-land-refs")
        .env("STW_UNDO_PAUSE_FILE", &marker)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..500 {
        if reached.exists() || child.try_wait().unwrap().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    std::fs::write(fx.path.join("lower"), "concurrent").unwrap();
    std::fs::write(&marker, "release").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(reached.exists(), "{result:?}");
    let race: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(race["error"]["code"], "target-worktree-dirty", "{race}");
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), base);
    assert_eq!(
        std::fs::read_to_string(fx.path.join("lower")).unwrap(),
        "concurrent"
    );
    std::fs::remove_file(fx.path.join("lower")).unwrap();

    change(&fx.path, &args, 0);
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), second);
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD@{0}"]), second);
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD@{1}"]), first);
    assert_eq!(git(&fx.path, &["status", "--porcelain"]), "");
    for path in ["lower", "upper"] {
        assert_eq!(
            std::fs::read_to_string(fx.path.join(path)).unwrap(),
            format!("{path}\n")
        );
    }
}

#[test]
fn land_stack_leases_the_linked_checkout_and_only_updates_its_own_head_log() {
    let fx = lines_fixture();
    let dir = fx.path.join("linked target");
    git(
        &fx.path,
        &[
            "worktree",
            "add",
            "-b",
            "staging",
            dir.to_str().unwrap(),
            "HEAD",
        ],
    );
    let main_log = git(&fx.path, &["reflog", "show", "HEAD"]);
    let base = git(&dir, &["rev-parse", "HEAD"]);
    let (a, _, first) = below_on(&fx, "lower");
    let (b, _, second) = above(&fx, &first, "upper");
    for (id, head) in [(&a, &first), (&b, &second)] {
        review(&fx.path, "terra-1", &["start", id], 0);
        vote(&fx, "sol-1", head, "Code-Review=+2");
    }
    let args = ["land", &b, "--stack", "--into", TARGET];
    std::fs::write(dir.join("notes"), "keep").unwrap();
    let plan = change(
        &fx.path,
        &["land", &b, "--stack", "--into", TARGET, "--dry-run"],
        0,
    );
    assert_eq!(landing_order(&plan), [a.as_str(), b.as_str()]);
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), base);
    std::fs::write(dir.join("upper"), "local").unwrap();
    let dirty = change(&fx.path, &args, 1);
    let error = &dirty["error"];
    assert_eq!(error["code"], "target-worktree-dirty");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.contains("linked target") && message.contains("upper"),
        "{dirty}"
    );
    assert!(
        error["next"][0]["command"]
            .as_str()
            .unwrap()
            .contains("git -C"),
        "{dirty}"
    );
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), base);
    assert_eq!(std::fs::read_to_string(dir.join("upper")).unwrap(), "local");
    std::fs::remove_file(dir.join("upper")).unwrap();
    let admin = git(&dir, &["rev-parse", "--absolute-git-dir"]);
    let lock = Path::new(&admin).join("HEAD.lock");
    std::fs::write(&lock, "held").unwrap();
    change(&fx.path, &args, 1);
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), base);
    assert!(!dir.join("lower").exists());
    std::fs::remove_file(lock).unwrap();
    change(&fx.path, &args, 0);
    assert_eq!(git(&dir, &["rev-parse", "HEAD@{0}"]), second);
    assert_eq!(git(&dir, &["rev-parse", "HEAD@{1}"]), first);
    assert_eq!(git(&dir, &["rev-parse", "HEAD@{2}"]), base);
    assert_eq!(git(&dir, &["status", "--porcelain"]), "?? notes");
    assert_eq!(std::fs::read_to_string(dir.join("notes")).unwrap(), "keep");
    assert_eq!(git(&fx.path, &["reflog", "show", "HEAD"]), main_log);
}

#[test]
fn current_patch_set_follows_restack_undo_and_redo() {
    let fx = lines_fixture();
    let (a, a_ws, first) = below(&fx, "lower");
    let (b, b_ws, _) = above(&fx, &first, "upper");
    advance(&fx, "upstream", "one\n");
    let check = |number: usize| {
        for (id, ws) in [(&a, &a_ws), (&b, &b_ws)] {
            let doc = change(&fx.path, &["show", id], 0);
            let row = &doc["data"]["change"];
            assert_eq!(row["current"], format!("{id}/{number}"), "{doc}");
            assert_eq!(row["head"], git(ws, &["rev-parse", "HEAD"]), "{doc}");
            assert_eq!(row["patch_sets"][number - 1]["head"], row["head"], "{doc}");
        }
    };
    check(1);
    let moved = change(&fx.path, &["restack", &b], 0);
    check(2);
    run(
        &fx.path,
        "terra-1",
        &["undo", moved["operation"].as_str().unwrap()],
        0,
    );
    check(3);
    run(&fx.path, "terra-1", &["redo"], 0);
    check(4);
}
