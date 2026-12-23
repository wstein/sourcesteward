//! A Change with an open conflict or a left-over marker does not land, is not published and gets no review; no CLEAR
//! moves over a conflict. No command makes a conflict yet, so the records are written with the product's writer.
use std::path::Path;

use gix::ObjectId;
use serde_json::Value;
use stw::conflicts::{
    record::{Kind, LabeledSide, Origin, OriginKind, PathRecord, Record, Side, State},
    Merge,
};

use super::change::{commit, git, json as change};
use super::local_review_autocarry::{advance, cleared, lines_fixture, review, run, TARGET};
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
        let report = run(&fx.path, "terra-1", &args, 1);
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
        1,
    );
    assert_eq!(code(&report), want, "prepare {report}");
    let report = review(&fx.path, "terra-1", &["start", id], 1);
    assert_eq!(code(&report), want, "review start {report}");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), target);
    assert_eq!(git(ws, &["rev-parse", "HEAD"]), head);
    message
}

fn with_staging() -> Fx {
    let fx = lines_fixture();
    git(&fx.path, &["branch", "staging"]);
    fx
}

#[test]
fn an_open_conflict_in_the_range_blocks_every_way_out() {
    let fx = with_staging();
    let (id, ws, head) = cleared(&fx);
    let base = git(&fx.path, &["rev-parse", TARGET]);
    put(&fx, &record(&fx, &id, &head, &head, &base));
    let message = assert_refused(&fx, &ws, &id, &head, "conflicted");
    assert!(message.contains("lines.txt"), "{message}");
    assert!(message.contains(&head[..12]), "{message}");
}

#[test]
fn a_record_of_a_commit_outside_the_range_or_a_resolved_one_blocks_nothing() {
    let fx = with_staging();
    let (id, _ws, head) = cleared(&fx);
    let base = git(&fx.path, &["rev-parse", TARGET]);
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
    review(&fx.path, "terra-1", &["start", &id], 1);
    let report = run(
        &fx.path,
        "terra-1",
        &["change", "land", &id, "--into", TARGET],
        1,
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
        1,
    );
    assert_eq!(code(&report), "conflict-markers", "{report}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn an_example_and_a_marker_the_base_already_had_pass() {
    let fx = with_staging();
    let old = "<<<<<<< STW conflict 1 of 1\nkept as data\n";
    let base = commit(&fx.path, "data.txt", old, "A marker line in the base");
    git(&fx.path, &["branch", "-f", "staging", &base]);
    let (id, ws) = super::change::start(&fx.path);
    // moved, indented, inside a longer line, or shorter than a marker
    let examples = "    <<<<<<< STW conflict 1 of 1\n\">>>>>>> STW end 1 of 1\\n\"\n<<<<<< STW conflict 1 of 1\n";
    std::fs::write(ws.join("moved.txt"), old).unwrap();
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
    let from = review(&fx.path, "terra-1", &["status", &id], 0)["subjects"][0]["versions"][0]
        ["head"]
        .as_str()
        .unwrap()
        .to_string();
    let by_hand = review(
        &fx.path,
        "terra-1",
        &["carry", "--from", &from, "--to", head],
        1,
    );
    assert_eq!(code(&by_hand), "conflicted-rebase", "{by_hand}");
    review(&fx.path, "terra-1", &["check", &id], 1);
}

/// A CLEAR that an older `stw` carried over a conflict: the record is made after the carry, and the landing and the
/// check refuse the chain.
#[test]
fn a_carry_already_made_over_a_conflict_does_not_count() {
    let (fx, id, report) = prepared(false);
    let head = report["head"].as_str().unwrap().to_string();
    let target = git(&fx.path, &["rev-parse", TARGET]);
    let old = review(&fx.path, "terra-1", &["status", &id], 0)["subjects"][0]["versions"][0]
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
    let check = review(&fx.path, "terra-1", &["check", &id], 1);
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
        1,
    );
    assert_eq!(code(&landing), "conflicted-rebase", "{landing}");
    assert_eq!(git(&fx.path, &["rev-parse", TARGET]), target);
}
