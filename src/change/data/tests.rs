use super::*;
use serde_json::json;
use std::io::Write;

fn ok<T>(value: Result<T>) -> T {
    value.unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}

struct Fixture {
    _dir: tempfile::TempDir,
    ctx: Ctx,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        gix::init(dir.path()).unwrap();
        // Fixture data only: the identity is set in the disposable repository, never in a real or global config.
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(dir.path().join(".git/config"))
                .unwrap(),
            "\n[user]\nname = Fixture\nemail = fixture@example.test"
        )
        .unwrap();
        let ctx = ok(Ctx::open(dir.path()));
        Self { _dir: dir, ctx }
    }
}

#[test]
fn events_are_numbered_canonical_and_chained() {
    let fx = Fixture::new();
    assert_eq!(
        ok(append(
            &fx.ctx,
            "changes",
            "K7M39QW2X4TB0",
            &json!({"b": 1, "a": {"z": 1, "y": [2, 1]}})
        )),
        1
    );
    assert_eq!(
        ok(append(
            &fx.ctx,
            "changes",
            "K7M39QW2X4TB0",
            &json!({"state": "landed"})
        )),
        2
    );
    let tip = ok(fx.ctx.reference("refs/stw/data/changes/K7M39QW2X4TB0")).unwrap();
    let have = ok(entries(&fx.ctx.repo, Some(tip)));
    let names: Vec<_> = have.iter().map(|e| e.filename.to_string()).collect();
    assert_eq!(names, ["000001.json", "000002.json"]);
    let first = fx.ctx.repo.find_blob(have[0].oid).unwrap();
    assert_eq!(
        String::from_utf8(first.data.clone()).unwrap(),
        "{\n  \"a\": {\n    \"y\": [\n      2,\n      1\n    ],\n    \"z\": 1\n  },\n  \"b\": 1\n}\n"
    );
    let commit = fx.ctx.repo.find_commit(tip).unwrap();
    assert_eq!(commit.parent_ids().count(), 1);
    assert_eq!(
        ok(events(&fx.ctx, "changes", "K7M39QW2X4TB0")),
        [
            json!({"a": {"z": 1, "y": [2, 1]}, "b": 1}),
            json!({"state": "landed"})
        ]
    );
    assert!(ok(events(&fx.ctx, "changes", "UNKNOWN")).is_empty());
}

#[test]
fn a_second_writer_at_the_same_tip_is_refused() {
    let fx = Fixture::new();
    ok(append(&fx.ctx, "logbook", "2026-12", &json!({"n": 0})));
    let mine = ok(stage_append(
        &fx.ctx,
        "logbook",
        "2026-12",
        &json!({"n": 1}),
    ));
    let theirs = ok(stage_append(
        &fx.ctx,
        "logbook",
        "2026-12",
        &json!({"n": 2}),
    ));
    ok(fx.ctx.update_refs_for(&[mine], "data"));
    assert!(fx.ctx.update_refs_for(&[theirs], "data").is_err());
    assert_eq!(
        ok(events(&fx.ctx, "logbook", "2026-12")),
        [json!({"n": 0}), json!({"n": 1})]
    );
}

#[test]
fn only_known_categories_and_plain_ids_are_accepted() {
    let fx = Fixture::new();
    let event = json!({});
    for (category, id) in [
        ("nope", "x"),
        ("", "x"),
        ("changes", ""),
        ("changes", "-x"),
        ("changes", "_x"),
        ("changes", "a/b"),
        ("changes", "a.b"),
        ("changes", "a b"),
        ("changes", ".."),
        ("changes", &"x".repeat(121)),
    ] {
        let e = append(&fx.ctx, category, id, &event).unwrap_err();
        assert_eq!(e.code, "invalid-data-record", "{category:?} {id:?}");
    }
    ok(append(&fx.ctx, "changes", &"x".repeat(120), &event));
    assert!(
        fx.ctx
            .repo
            .references()
            .unwrap()
            .prefixed("refs/stw/data/")
            .unwrap()
            .count()
            == 1
    );
}

#[test]
fn an_event_is_one_json_object() {
    let fx = Fixture::new();
    for event in [json!([1]), json!(1), json!("x"), json!(null)] {
        let e = append(&fx.ctx, "backlog", "B-1", &event).unwrap_err();
        assert_eq!(e.code, "invalid-data-record", "{event}");
    }
    assert!(ok(list(&fx.ctx, None)).is_empty());
}

#[test]
fn a_tree_with_a_gap_or_a_foreign_entry_is_not_extended() {
    let fx = Fixture::new();
    let repo = &fx.ctx.repo;
    let blob = repo.write_blob(b"{}\n").unwrap().detach();
    for names in [
        vec!["000002.json"],
        vec!["000001.json", "000003.json"],
        vec!["notes.txt"],
    ] {
        let tree = repo
            .write_object(&Tree {
                entries: names
                    .iter()
                    .map(|n| Entry {
                        mode: EntryKind::Blob.into(),
                        filename: (*n).into(),
                        oid: blob,
                    })
                    .collect(),
            })
            .unwrap()
            .detach();
        let tip = ok(commit(repo, tree, vec![], "x\n"));
        repo.reference(
            "refs/stw/data/decisions/D-1",
            tip,
            gix::refs::transaction::PreviousValue::Any,
            "t",
        )
        .unwrap();
        let e = append(&fx.ctx, "decisions", "D-1", &json!({})).unwrap_err();
        assert_eq!(e.code, "invalid-data-record", "{names:?}");
    }
}

#[test]
fn the_list_names_known_records_only() {
    let fx = Fixture::new();
    ok(append(&fx.ctx, "decisions", "D-2", &json!({})));
    ok(append(&fx.ctx, "changes", "K7M39QW2X4TB0", &json!({})));
    ok(append(&fx.ctx, "dayboard", "today", &json!({})));
    let tip = ok(fx.ctx.reference("refs/stw/data/changes/K7M39QW2X4TB0")).unwrap();
    for stray in [
        "refs/stw/data/other/x",
        "refs/stw/data/changes/-bad",
        "refs/stw/data/loose",
    ] {
        fx.ctx
            .repo
            .reference(stray, tip, gix::refs::transaction::PreviousValue::Any, "t")
            .unwrap();
    }
    let all: Vec<_> = ok(list(&fx.ctx, None))
        .into_iter()
        .map(|(c, i)| format!("{c}/{i}"))
        .collect();
    assert_eq!(
        all,
        ["changes/K7M39QW2X4TB0", "dayboard/today", "decisions/D-2"]
    );
    assert_eq!(
        ok(list(&fx.ctx, Some("decisions"))),
        [("decisions".to_string(), "D-2".to_string())]
    );
    assert!(is_public("changes") && is_public("logbook"));
    assert!(!is_public("dayboard") && !is_public("conflicts") && !is_public("conflict-pins"));
}

#[test]
fn a_fetch_already_applied_by_a_peer_is_done() {
    let fx = Fixture::new();
    let planned = ok(stage_append(&fx.ctx, "backlog", "peer", &json!({"n": 1})));
    ok(update_refs(&fx.ctx, std::slice::from_ref(&planned)));
    ok(apply_fetch_edits(&fx.ctx, std::slice::from_ref(&planned)));
    ok(append(&fx.ctx, "backlog", "peer", &json!({"n": 2})));
    ok(apply_fetch_edits(&fx.ctx, std::slice::from_ref(&planned)));
    assert_eq!(ok(events(&fx.ctx, "backlog", "peer")).len(), 2);
}

#[test]
fn a_fetch_conflicting_with_a_peer_remains_refused() {
    let fx = Fixture::new();
    ok(append(&fx.ctx, "backlog", "peer", &json!({"n": 0})));
    let planned = ok(stage_append(&fx.ctx, "backlog", "peer", &json!({"n": 1})));
    ok(append(&fx.ctx, "backlog", "peer", &json!({"n": 2})));
    assert_eq!(
        apply_fetch_edits(&fx.ctx, &[planned]).unwrap_err().code,
        "moved-since"
    );
    assert_eq!(
        ok(events(&fx.ctx, "backlog", "peer")),
        [json!({"n": 0}), json!({"n": 2})]
    );
}

#[test]
fn a_fetch_completes_remaining_edits_when_a_peer_applied_one() {
    let fx = Fixture::new();
    let first = ok(stage_append(&fx.ctx, "backlog", "first", &json!({"n": 1})));
    let second = ok(stage_append(&fx.ctx, "backlog", "second", &json!({"n": 2})));
    ok(update_refs(&fx.ctx, std::slice::from_ref(&first)));
    ok(append(&fx.ctx, "backlog", "first", &json!({"n": 3})));
    ok(apply_fetch_edits(&fx.ctx, &[first, second]));
    assert_eq!(
        ok(events(&fx.ctx, "backlog", "first")),
        [json!({"n": 1}), json!({"n": 3})]
    );
    assert_eq!(ok(events(&fx.ctx, "backlog", "second")), [json!({"n": 2})]);
}

#[test]
fn two_fetch_runs_allocate_different_namespaces() {
    let fx = Fixture::new();
    let (first, prefix) = ok(incoming_run(&fx.ctx));
    let (second, other) = ok(incoming_run(&fx.ctx));
    assert_ne!(first, second);
    assert_ne!(prefix, other);
}

#[test]
fn the_read_only_check_refuses_over_the_record_size_limit_like_an_append() {
    let fx = Fixture::new();
    let event = json!({"text": "x".repeat(600_000)});
    ok(check_append(&fx.ctx, "changes", "big", &event));
    ok(append(&fx.ctx, "changes", "big", &event));
    let checked = check_append(&fx.ctx, "changes", "big", &event).unwrap_err();
    let staged = stage_append(&fx.ctx, "changes", "big", &event).unwrap_err();
    assert_eq!(checked.code, "invalid-data-record");
    assert_eq!(checked.message, staged.message);
}

#[test]
fn moved_refs_name_the_callers_recovery_command() {
    let fx = Fixture::new();
    ok(append(&fx.ctx, "logbook", "2026-12", &json!({"n": 0})));
    let stale = ok(stage_append(
        &fx.ctx,
        "logbook",
        "2026-12",
        &json!({"n": 1}),
    ));
    ok(append(&fx.ctx, "logbook", "2026-12", &json!({"n": 2})));
    for (operation, next) in [
        ("claim", "stw claim --help"),
        ("message", "stw message --help"),
        ("data", "stw data --help"),
        ("resolve", "stw change resolve --help"),
        ("restack", "stw change restack --help"),
        ("change recover", "stw change recover --help"),
        ("change", "stw change --help"),
        ("undo", "stw undo"),
        ("redo", "stw redo"),
        ("change repair", "stw change repair --help"),
    ] {
        let error = fx
            .ctx
            .update_refs_for(std::slice::from_ref(&stale), operation)
            .unwrap_err();
        assert_eq!(error.next, next, "{operation}");
    }
}
