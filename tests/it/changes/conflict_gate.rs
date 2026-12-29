//! A Change with an open conflict or a left-over marker does not land, is not published and gets no review; no CLEAR
//! moves over a conflict. No command makes a conflict yet, so the records are written with the product's writer.
use std::path::Path;

use gix::ObjectId;
use serde_json::Value;
use stw::conflicts::{
    record::{Kind, LabeledSide, Origin, OriginKind, PathRecord, Record, Side, State},
    Merge,
};

use super::change::{commit, git, json as change, start};
use super::local_review_autocarry::{advance, cleared, lines_fixture, review, run, vote, TARGET};
use super::status_land_blockers::assert_json_blocker;
use crate::common::Fx;

fn oid(hex: &str) -> ObjectId {
    ObjectId::from_hex(hex.as_bytes()).unwrap()
}

/// An open conflict in `lines.txt` of the commit `commit`, replayed from `source` onto `onto`.
fn record(fx: &Fx, id: &str, commit: &str, source: &str, onto: &str) -> Record {
    let side = |text: &str| {
        let file = fx.path.join("side");
        std::fs::write(&file, text).unwrap();
        let hex = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
        std::fs::remove_file(file).unwrap();
        LabeledSide {
            side: Some(Side {
                oid: oid(&hex),
                mode: 0o100644,
            }),
            label: text.trim().to_string(),
        }
    };
    Record {
        schema: 1,
        change: id.to_string(),
        commit: oid(commit),
        source: oid(source),
        parent: oid(onto),
        origin: Origin {
            op: "test".to_string(),
            onto: oid(onto),
            old_head: oid(source),
            kind: OriginKind::Rebase,
            at: 1,
        },
        paths: vec![PathRecord {
            path: "lines.txt".to_string(),
            kind: Kind::Text,
            terms: Merge::new(vec![side("ours\n"), side("base\n"), side("theirs\n")]).unwrap(),
            blocks: None,
        }],
        state: State::Open,
        resolved_by: None,
        resolved_at: None,
        truncated: false,
        total_paths: 1,
    }
}

fn put(fx: &Fx, record: &Record) {
    stw::record_conflict(&fx.path, record).unwrap();
}

fn code(report: &Value) -> &str {
    // `change` nests the refusal, `review` does not
    report["error"]["code"]
        .as_str()
        .or(report["code"].as_str())
        .unwrap_or_default()
}

/// Every gate of a saved and cleared Change answers `want`, and nothing moved.
fn assert_refused(fx: &Fx, ws: &Path, id: &str, head: &str, want: &str) -> String {
    let target = git(&fx.path, &["rev-parse", TARGET]);
    let into = ["--into", TARGET];
    let mut message = String::new();
    for args in [
        vec!["change", "land", id],
        vec!["change", "land", id, "--dry-run"],
        vec![
            "change",
            "land",
            id,
            "--reviewed",
            "--expect-head",
            head,
            "--expect-target",
            &target,
        ],
        vec!["change", "publish", id, "--branch", "topic"],
        vec!["change", "publish", id, "--branch", "topic", "--dry-run"],
    ] {
        let mut args = args;
        if args[1] == "land" {
            args.extend(into);
        }
        let report = run(&fx.path, "terra-1", &args, 2);
        // a head that cannot be reviewed has no review to land or to check
        if want == "conflict-markers" && args.contains(&"--reviewed") {
            assert_eq!(code(&report), "review-required", "{args:?} {report}");
            continue;
        }
        assert_eq!(code(&report), want, "{args:?} {report}");
        message = report["error"]["message"].as_str().unwrap().to_string();
    }
    let report = run(
        &fx.path,
        "terra-1",
        &[
            "change",
            "prepare",
            id,
            "--into",
            TARGET,
            "--expect-head",
            head,
            "--expect-target",
            &target,
        ],
        2,
    );
    assert_eq!(code(&report), want, "prepare {report}");
    let report = review(&fx.path, "terra-1", &["start", id], 2);
    assert_eq!(code(&report), want, "review start {report}");
    let report = review(&fx.path, "terra-1", &["check", id], 2);
    let checked = if want == "conflict-markers" {
        "no-review"
    } else {
        want
    };
    assert_eq!(code(&report), checked, "review check {report}");
    let status = review(&fx.path, "terra-1", &["status", id], 0).to_string();
    assert!(!status.contains("ready-to-land"), "{status}");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), target);
    assert_eq!(git(ws, &["rev-parse", "HEAD"]), head);
    message
}

fn with_staging() -> Fx {
    let fx = lines_fixture();
    git(&fx.path, &["branch", "-f", "staging"]);
    fx
}

#[test]
fn an_open_conflict_in_the_range_blocks_every_way_out() {
    let fx = with_staging();
    let (id, ws, head) = cleared(&fx);
    let base = git(&fx.path, &["rev-parse", TARGET]);
    put(&fx, &record(&fx, &id, &head, &head, &base));
    assert_json_blocker(&fx, &id, "blocked", "conflicted");
    let message = assert_refused(&fx, &ws, &id, &head, "conflicted");
    assert!(message.contains("lines.txt"), "{message}");
    assert!(message.contains(&head[..12]), "{message}");
}

#[test]
fn a_record_of_a_commit_outside_the_range_or_a_resolved_one_blocks_nothing() {
    let fx = with_staging();
    let (id, _ws, head) = cleared(&fx);
    let base = git(&fx.path, &["rev-parse", TARGET]);
    // a conflict commit that the target has already is not on its way
    put(&fx, &record(&fx, &id, &base, &base, &base));
    // the conflict commit was undone: it is not in the range of the Change
    let gone = git(
        &fx.path,
        &["commit-tree", "-p", &base, "-m", "gone", "HEAD^{tree}"],
    );
    put(&fx, &record(&fx, &id, &gone, &gone, &base));
    let mut solved = record(&fx, &id, &head, &head, &base);
    solved.state = State::Resolved;
    solved.paths[0].terms = Merge::resolved(solved.paths[0].terms.terms()[0].clone());
    solved.resolved_by = Some(oid(&head));
    solved.resolved_at = Some(2);
    put(&fx, &solved);
    let report = run(
        &fx.path,
        "terra-1",
        &["change", "land", &id, "--into", TARGET],
        0,
    );
    assert_eq!(report["outcome"], "done", "{report}");
}

#[test]
fn a_new_marker_line_blocks_without_any_record() {
    let fx = with_staging();
    let (id, ws, _) = cleared(&fx);
    let head = commit(
        &ws,
        "lines.txt",
        "<<<<<<< STW conflict 1 of 1\r\nmine\r\n>>>>>>> STW end 1 of 1\r\n",
        "Markers left over",
    );
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 2);
    let report = run(
        &fx.path,
        "terra-1",
        &["change", "land", &id, "--into", TARGET],
        2,
    );
    assert_eq!(code(&report), "conflict-markers", "{report}");
    let message = report["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("lines.txt") && message.contains("indented"),
        "{message}"
    );
    let report = run(
        &fx.path,
        "terra-1",
        &["change", "publish", &id, "--branch", "topic"],
        2,
    );
    assert_eq!(code(&report), "conflict-markers", "{report}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn an_old_marker_becomes_a_blocker_when_its_base_is_no_longer_a_default_branch() {
    let fx = with_staging();
    commit(
        &fx.path,
        "example.txt",
        "<<<<<<< STW conflict 1 of 1\n",
        "Old marker",
    );
    git(&fx.path, &["branch", "-f", "staging", "main"]);
    let (id, _ws, _) = cleared(&fx);
    // The marker was in the base at review time. With no default branch the gate checks every line.
    git(&fx.path, &["branch", "-m", "trunk"]);
    assert_json_blocker(&fx, &id, "blocked", "conflict-markers");
}

#[test]
fn an_example_and_a_marker_the_base_already_had_pass() {
    let fx = with_staging();
    let old = "<<<<<<< STW conflict 1 of 1\nkept as data\n";
    let base = commit(&fx.path, "data.txt", old, "A marker line in the base");
    git(&fx.path, &["branch", "-f", "staging", &base]);
    let (id, ws) = super::change::start_on(&fx.path, TARGET);
    // moved, indented, inside a longer line, or shorter than a marker
    let examples = "    <<<<<<< STW conflict 1 of 1\n\">>>>>>> STW end 1 of 1\\n\"\n<<<<<< STW conflict 1 of 1\n";
    // another line end is the same line
    std::fs::write(ws.join("moved.txt"), old.replace('\n', "\r\n")).unwrap();
    std::fs::remove_file(ws.join("data.txt")).unwrap();
    commit(&ws, "doc.md", examples, "Examples");
    change(&ws, &["save", &id], 0);
    let report = run(
        &fx.path,
        "terra-1",
        &["change", "land", &id, "--into", TARGET],
        0,
    );
    assert_eq!(report["outcome"], "done", "{report}");
}

/// Every way to a branch, for a Change above another one with the conflict or the marker: the commit below would
/// arrive with it.
#[test]
fn every_way_to_a_branch_looks_at_the_changes_below() {
    for marker in [false, true] {
        let fx = with_staging();
        let (below, ws, mut head_below) = cleared(&fx);
        if marker {
            head_below = commit(
                &ws,
                "left.txt",
                "<<<<<<< STW conflict 1 of 1\n",
                "Left over",
            );
            change(&ws, &["save", &below], 0);
        }
        let started = change(
            &fx.path,
            &["start", "--name", "above", "--base", &head_below],
            0,
        );
        let above = started["change"]["id"].as_str().unwrap().to_string();
        let ws = std::path::PathBuf::from(started["change"]["worktree"].as_str().unwrap());
        let head = commit(&ws, "above.txt", "above\n", "Above");
        change(&ws, &["save", &above], 0);
        let target = git(&fx.path, &["rev-parse", TARGET]);
        if !marker {
            review(
                &fx.path,
                "terra-1",
                &[
                    "start",
                    &above,
                    "--base",
                    &target,
                    "--into",
                    TARGET,
                    "--expect-head",
                    &head,
                ],
                0,
            );
            vote(&fx, "sol-1", &head, "Code-Review=+2");
            put(&fx, &record(&fx, &below, &head_below, &head_below, &target));
        }
        let want = if marker {
            "conflict-markers"
        } else {
            "conflicted"
        };
        assert_refused(&fx, &ws, &above, &head, want);
    }
}

#[test]
fn a_record_that_cannot_be_read_stops_the_way_and_is_named() {
    let fx = with_staging();
    let (id, _ws, _head) = cleared(&fx);
    let name = format!("refs/stw/data/conflicts/{id}");
    let tree = git(&fx.path, &["mktree"]);
    let bad = git(&fx.path, &["commit-tree", "-m", "bad", &tree]);
    let file = fx.path.join("bad");
    std::fs::write(&file, "not json").unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    std::fs::remove_file(file).unwrap();
    let listing = fx.path.join("listing");
    std::fs::write(&listing, format!("100644 blob {blob}\t000001.json\n")).unwrap();
    let out = std::process::Command::new("git")
        .current_dir(&fx.path)
        .arg("mktree")
        .stdin(std::fs::File::open(&listing).unwrap())
        .output()
        .unwrap();
    std::fs::remove_file(listing).unwrap();
    let tree = String::from_utf8(out.stdout).unwrap().trim().to_string();
    let event = git(&fx.path, &["commit-tree", "-p", &bad, "-m", "event", &tree]);
    git(&fx.path, &["update-ref", &name, &event]);
    let report = run(
        &fx.path,
        "terra-1",
        &["change", "land", &id, "--into", TARGET],
        1,
    );
    assert_json_blocker(&fx, &id, "blocked", "invalid-conflict-record");
    assert_eq!(code(&report), "invalid-conflict-record", "{report}");
    assert!(report.to_string().contains(&name), "{report}");
}

/// A parent and a child Change in a repository whose default branch is `trunk`, with a conflict in the parent.
fn stacked_on_trunk() -> (Fx, String, std::path::PathBuf, String) {
    let fx = lines_fixture();
    git(&fx.path, &["branch", "-M", "trunk"]);
    git(&fx.path, &["config", "stw.durableBranches", "trunk"]);
    let trunk = git(&fx.path, &["rev-parse", "trunk"]);
    let (below, ws) = start(&fx.path);
    let head_below = commit(&ws, "below.txt", "below\n", "Below");
    change(&ws, &["save", &below], 0);
    let started = change(
        &fx.path,
        &["start", "--name", "above", "--base", &head_below],
        0,
    );
    let above = started["change"]["id"].as_str().unwrap().to_string();
    let ws = std::path::PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    commit(&ws, "above.txt", "above\n", "Above");
    change(&ws, &["save", &above], 0);
    put(&fx, &record(&fx, &below, &head_below, &head_below, &trunk));
    (fx, above, ws, trunk)
}

#[test]
fn a_default_branch_of_another_name_is_known_by_the_head_of_the_remote() {
    let (fx, above, _ws, trunk) = stacked_on_trunk();
    let dir = crate::common::tempdir();
    let bare = dir.path().join("remote.git");
    let bare = bare.to_str().unwrap();
    git(&fx.path, &["init", "-q", "--bare", "-b", "trunk", bare]);
    fx.set_origin_url(bare);
    git(&fx.path, &["push", "-q", "origin", "trunk"]);
    git(&fx.path, &["remote", "set-head", "origin", "trunk"]);
    // the local branch is gone: only the head of the remote says where work arrives
    git(&fx.path, &["checkout", "-q", "-b", "other", &trunk]);
    git(&fx.path, &["branch", "-q", "-D", "trunk"]);
    let report = review(&fx.path, "terra-1", &["start", &above], 2);
    assert_eq!(code(&report), "conflicted", "{report}");
    let report = run(
        &fx.path,
        "terra-1",
        &["change", "publish", &above, "--branch", "topic"],
        2,
    );
    assert_eq!(code(&report), "conflicted", "{report}");
}

#[test]
fn without_a_known_target_every_commit_of_the_work_is_looked_at() {
    let (fx, above, _ws, _trunk) = stacked_on_trunk();
    let report = review(&fx.path, "terra-1", &["start", &above], 2);
    assert_eq!(code(&report), "conflicted", "{report}");
}

/// No branch has a default name, but a Change was landed: what it brought is not new.
#[test]
fn without_a_default_branch_a_landed_change_says_what_has_arrived() {
    let fx = lines_fixture();
    git(&fx.path, &["branch", "-M", "trunk"]);
    git(&fx.path, &["config", "stw.durableBranches", "trunk"]);
    commit(
        &fx.path,
        "left.txt",
        "<<<<<<< STW conflict 1 of 1\n",
        "Left",
    );
    for (file, land) in [("first.txt", true), ("second.txt", false)] {
        let (id, ws) = start(&fx.path);
        commit(&ws, file, "work\n", file);
        change(&ws, &["save", &id], 0);
        if land {
            change(&fx.path, &["land", &id, "--into", "trunk"], 0);
        } else {
            review(&fx.path, "terra-1", &["start", &id], 0);
        }
    }
}

/// Local `main` and `origin/main` differ: the closer one says what is new, whichever of the two it is.
#[test]
fn only_what_no_default_branch_has_is_new() {
    for local_ahead in [true, false] {
        let fx = lines_fixture();
        let dir = crate::common::tempdir();
        let bare = dir.path().join("remote.git");
        let bare = bare.to_str().unwrap();
        git(&fx.path, &["init", "-q", "--bare", "-b", "main", bare]);
        fx.set_origin_url(bare);
        let old = git(&fx.path, &["rev-parse", "main"]);
        let marked = commit(
            &fx.path,
            "left.txt",
            "<<<<<<< STW conflict 1 of 1\n",
            "Left",
        );
        let remote = if local_ahead { &old } else { &marked };
        git(
            &fx.path,
            &["push", "-q", "origin", &format!("{remote}:refs/heads/main")],
        );
        git(&fx.path, &["fetch", "-q", "origin"]);
        let started = change(&fx.path, &["start", "--name", "work", "--base", &marked], 0);
        let id = started["change"]["id"].as_str().unwrap().to_string();
        let ws = std::path::PathBuf::from(started["change"]["worktree"].as_str().unwrap());
        commit(&ws, "work.txt", "work\n", "Work");
        change(&ws, &["save", &id], 0);
        if !local_ahead {
            git(&fx.path, &["reset", "-q", "--hard", &old]);
        }
        review(&fx.path, "terra-1", &["start", &id], 0);
    }
}

/// The record says that the reviewed commit met a conflict when it was replayed elsewhere: the record is open and its
/// conflict commit is not in the way of anything.
#[test]
fn no_clear_is_carried_off_a_commit_that_met_a_conflict() {
    let fx = with_staging();
    let (id, _ws, old) = cleared(&fx);
    let target = advance(&fx, "upstream", "one\n");
    put(&fx, &record(&fx, &id, &target, &old, &target));
    let report = run(
        &fx.path,
        "terra-1",
        &[
            "change",
            "prepare",
            &id,
            "--into",
            TARGET,
            "--expect-head",
            &old,
            "--expect-target",
            &target,
        ],
        0,
    );
    assert_eq!(report["carry"]["carried"], false, "{report}");
    assert_eq!(report["carry"]["reason"], "conflicted-rebase", "{report}");
}

/// A cleared Change is rebased cleanly by `prepare`, after a record says that its commit met a conflict on the way.
fn prepared(conflict: bool) -> (Fx, String, Value) {
    let fx = with_staging();
    let (id, _ws, old) = cleared(&fx);
    let target = advance(&fx, "upstream", "one\n");
    if conflict {
        // resolved, so that only the carry is in question; the resolved commit is not in the range any more
        let mut solved = record(&fx, &id, &target, &old, &target);
        solved.state = State::Resolved;
        solved.paths[0].terms = Merge::resolved(solved.paths[0].terms.terms()[0].clone());
        solved.resolved_by = Some(oid(&target));
        solved.resolved_at = Some(2);
        put(&fx, &solved);
    }
    let report = run(
        &fx.path,
        "terra-1",
        &[
            "change",
            "prepare",
            &id,
            "--into",
            TARGET,
            "--expect-head",
            &old,
            "--expect-target",
            &target,
        ],
        0,
    );
    (fx, id, report)
}

#[test]
fn no_clear_is_carried_over_a_conflict() {
    let (_fx, _id, report) = prepared(false);
    assert_eq!(report["carry"]["carried"], true, "{report}");
    let (fx, id, report) = prepared(true);
    assert_eq!(report["carry"]["carried"], false, "{report}");
    assert_eq!(report["carry"]["reason"], "conflicted-rebase", "{report}");
    let head = report["head"].as_str().unwrap();
    let from = review(&fx.path, "terra-1", &["status", &id], 0)["data"]["items"][0]["patch_sets"]
        [0]["head"]
        .as_str()
        .unwrap()
        .to_string();
    let by_hand = review(
        &fx.path,
        "terra-1",
        &["carry", "--from", &from, "--to", head],
        2,
    );
    assert_eq!(code(&by_hand), "conflicted-rebase", "{by_hand}");
    review(&fx.path, "terra-1", &["check", &id], 2);
}

/// A CLEAR that an older `stw` carried over a conflict: the record is made after the carry, and the landing and the
/// check refuse the chain.
#[test]
fn a_carry_already_made_over_a_conflict_does_not_count() {
    let (fx, id, report) = prepared(false);
    let head = report["head"].as_str().unwrap().to_string();
    let target = git(&fx.path, &["rev-parse", TARGET]);
    let old = review(&fx.path, "terra-1", &["status", &id], 0)["data"]["items"][0]["patch_sets"][0]
        ["head"]
        .as_str()
        .unwrap()
        .to_string();
    let mut solved = record(&fx, &id, &target, &old, &target);
    solved.state = State::Resolved;
    solved.paths[0].terms = Merge::resolved(solved.paths[0].terms.terms()[0].clone());
    solved.resolved_by = Some(oid(&head));
    solved.resolved_at = Some(2);
    put(&fx, &solved);
    let check = review(&fx.path, "terra-1", &["check", &id], 2);
    assert_eq!(code(&check), "conflicted-rebase", "{check}");
    let landing = run(
        &fx.path,
        "terra-1",
        &[
            "change",
            "land",
            &id,
            "--into",
            TARGET,
            "--reviewed",
            "--expect-head",
            &head,
            "--expect-target",
            &target,
        ],
        2,
    );
    assert_eq!(code(&landing), "conflicted-rebase", "{landing}");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), target);
}

/// Without a default branch an old marker line counts as new: the refusal says how to name the branch.
#[test]
fn a_marker_line_without_a_default_branch_names_the_way_to_set_it() {
    let fx = lines_fixture();
    git(&fx.path, &["branch", "-M", "trunk"]);
    git(&fx.path, &["config", "stw.durableBranches", "trunk"]);
    commit(
        &fx.path,
        "left.txt",
        "<<<<<<< STW conflict 1 of 1\n",
        "Left",
    );
    let (id, ws) = start(&fx.path);
    commit(&ws, "work.txt", "work\n", "Work");
    change(&ws, &["save", &id], 0);
    let report = review(&fx.path, "terra-1", &["start", &id], 2);
    assert_eq!(code(&report), "conflict-markers", "{report}");
    assert!(
        report.to_string().contains("git remote set-head"),
        "{report}"
    );
}
