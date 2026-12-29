//! The common journal (`stw::journal`): ids, records, hold refs, the order of the writes and the retention.
use std::path::Path;

use stw::journal::{self, Journal, STATE_COMPLETED, STATE_FAILED, STATE_PREPARED};

use crate::common::Fx;

fn oid(fx: &Fx, n: u32) -> gix::ObjectId {
    fx.commit(
        None,
        &[("a.txt", Some(&format!("{n}\n")))],
        &format!("c{n}"),
    )
}

fn refs_below(repo: &gix::Repository, prefix: &str) -> Vec<String> {
    let mut v: Vec<String> = repo
        .references()
        .unwrap()
        .prefixed(prefix)
        .unwrap()
        .filter_map(|r| r.ok().map(|r| r.name().as_bstr().to_string()))
        .collect();
    v.sort();
    v
}

#[test]
fn readers_accept_two_id_widths_and_writers_use_twelve_hex_digits() {
    let id = journal::new_id("tidy");
    assert!(journal::valid_id(&id), "{id}");
    assert!(id.starts_with("tidy-"));
    let suffix = id.rsplit_once("Z-").unwrap().1;
    assert_eq!(suffix.len(), 12);
    assert!(suffix
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    for good in [
        "tidy-20261111T123456Z-0a1b",
        "tidy-20261111T123456Z-0a1b2c3d4e5f",
    ] {
        assert!(journal::valid_id(good), "{good}");
    }
    assert_eq!(
        journal::id_from_run("sync", "20261111T123456123456Z-0a1b2c3d"),
        "sync-20261111T123456Z-0a1b"
    );
    for bad in [
        "",
        "tidy",
        "tidy-20261111T123456Z-zzzz",
        "tidy-20261111T123456Z-0a1",
        "tidy-20261111T123456Z-0a1b2",
        "tidy-20261111T123456Z-0a1b2c3d",
        "tidy-20261111T123456Z-0a1b2c3d4e5",
        "tidy-20261111T123456Z-0a1b2c3d4e5ff",
        "tidy-20261111T123456Z-0a1b2c3d4e5F",
        "../x-20261111T123456Z-0a1b",
        "Tidy-20261111T123456Z-0a1b",
        "-20261111T123456Z-0a1b",
    ] {
        assert!(!journal::valid_id(bad), "{bad}");
    }
}

#[test]
fn new_operation_ids_vary_above_the_legacy_suffix() {
    let ids = (0..8).map(|_| journal::new_id("tidy")).collect::<Vec<_>>();
    let upper = |id: &str| u64::from_str_radix(id.rsplit_once("Z-").unwrap().1, 16).unwrap() >> 16;
    assert!(ids[1..].iter().any(|id| upper(id) != upper(&ids[0])));
}

#[test]
fn mixed_id_widths_are_loaded_and_listed_in_record_order() {
    use crate::absorption::absorb_fx::Fx as CliFx;
    use crate::history::undo::json;

    let fx = CliFx::new();
    let repo = gix::open(&fx.r).unwrap();
    let dir = journal::dir_of(&repo);
    std::fs::create_dir_all(&dir).unwrap();
    let legacy = "tidy-20261111T123456Z-aaaa";
    let extended = "tidy-20261111T123456Z-aaaa01234567";
    let first = "tidy-20261111T123456Z-ffff01234567";
    let time = 1_794_401_696_000_000u64;
    for (id, started_us) in [(extended, time + 1), (legacy, time + 1), (first, time)] {
        let record = serde_json::json!({
            "type": "operation", "id": id, "command": "tidy",
            "started_us": started_us, "worktree": fx.r, "state": STATE_COMPLETED,
            "refs": []
        });
        std::fs::write(dir.join(format!("{id}.json")), record.to_string()).unwrap();
    }
    let (records, damaged) = journal::list_checked(&repo).unwrap();
    assert!(damaged.is_empty(), "{damaged:?}");
    assert_eq!(
        records.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
        [first, legacy, extended]
    );
    for id in [legacy, extended, first] {
        assert_eq!(journal::load(&repo, id).unwrap().unwrap().id, id);
    }

    let out = fx.stw(&["oplog", "operations", "--limit", "1", "--json"]);
    assert_eq!(out.rc, 0, "{}\n{}", out.out, out.err);
    let doc = json(&out);
    assert_eq!(doc["schema_version"], 5);
    assert_eq!(doc["command"], "oplog operations");
    assert_eq!(doc["outcome"], "listed");
    assert_eq!(doc["data"]["total"], 3);
    assert!(doc["data"]["next_cursor"].is_null());
    let operation = &doc["data"]["items"][0];
    assert_eq!(operation["id"], extended);
    assert_eq!(operation["repo"], ".");
    assert_eq!(operation["worktree"], ".");
    assert_eq!(operation["at"], "2026-11-11T12:54:56.000001Z");
    assert_eq!(
        operation["by"],
        serde_json::json!({"state":"unknown","reason":"not-recorded"})
    );
    assert_eq!(operation["state"], "completed");
    assert_eq!(operation["args"], serde_json::json!([]));
    assert!(operation.get("yours").is_none());
    assert!(operation["undo_of"].is_null());
    assert!(operation["undone_by"].is_null());
    assert_eq!(doc["data"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(doc["writes"], serde_json::json!([]));

    // Empty records let the dry-run test name resolution without any ref changes.
    let prefix = "tidy-20261111T123456Z-aaa";
    let out = fx.stw(&["undo", prefix, "--dry-run", "--json"]);
    assert_eq!(out.rc, 2, "{}\n{}", out.out, out.err);
    let doc = json(&out);
    assert_eq!(doc["error"]["code"], "ambiguous-id");
    assert_eq!(doc["writes"], serde_json::json!([]));
    for (typed, expected) in [
        (legacy, legacy),
        (extended, extended),
        ("tidy-20261111T123456Z-aaaa0", extended),
    ] {
        let out = fx.stw(&["undo", typed, "--dry-run", "--json"]);
        assert_eq!(out.rc, 2, "{}\n{}", out.out, out.err);
        let doc = json(&out);
        assert_eq!(doc["error"]["code"], "nothing-to-undo");
        assert_eq!(
            doc["error"]["message"],
            format!("{expected} changed no ref")
        );
        assert_eq!(doc["writes"], serde_json::json!([]));
    }
}

#[test]
fn an_entry_holds_the_old_value_before_the_record_exists_and_the_new_one_when_completed() {
    let fx = Fx::new();
    let (a, b) = (oid(&fx, 1), oid(&fx, 2));
    let repo = fx.repo();
    let id = journal::new_id("absorb");
    let mut j = Journal::begin(&repo, id.clone(), "absorb", &fx.path, "");
    assert!(
        journal::load(&repo, &id).unwrap().is_none(),
        "no file before the first entry"
    );
    let i = j
        .prepare_ref(&repo, "refs/heads/main", Some(a), Some(b), false, "")
        .unwrap();
    assert_eq!(
        refs_below(&repo, "refs/stw/op/"),
        vec![format!("refs/stw/op/{id}/1")]
    );
    let rec = journal::load(&repo, &id).unwrap().unwrap();
    assert_eq!(rec.id, id);
    assert_eq!(rec.refs[0].state, STATE_PREPARED);
    assert_eq!(rec.refs[0].before.as_deref(), Some(a.to_string().as_str()));
    j.finish_ref(&repo, i, STATE_COMPLETED, Some(b)).unwrap();
    j.finish().unwrap();
    assert_eq!(refs_below(&repo, "refs/stw/op/").len(), 2);
    let rec = journal::load(&repo, &id).unwrap().unwrap();
    assert_eq!(rec.state, STATE_COMPLETED);
    assert_eq!(rec.refs[0].after.as_deref(), Some(b.to_string().as_str()));
    assert_eq!(rec.completed().count(), 1);
    assert!(!rec.is_undo());
    let f = std::fs::metadata(journal::dir_of(&repo).join(format!("{id}.json"))).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(f.permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_failed_entry_keeps_no_new_value_and_the_operation_fails() {
    let fx = Fx::new();
    let a = oid(&fx, 1);
    let repo = fx.repo();
    let id = journal::new_id("tidy");
    let mut j = Journal::begin(&repo, id.clone(), "tidy", &fx.path, "");
    let i = j
        .prepare_ref(&repo, "refs/heads/x", Some(a), None, false, "")
        .unwrap();
    j.finish_ref(&repo, i, STATE_FAILED, None).unwrap();
    j.finish().unwrap();
    let rec = journal::load(&repo, &id).unwrap().unwrap();
    assert_eq!(rec.state, STATE_FAILED);
    assert_eq!(rec.completed().count(), 0);
}

#[test]
fn the_first_write_never_replaces_a_record_of_the_same_id() {
    let fx = Fx::new();
    let a = oid(&fx, 1);
    let repo = fx.repo();
    let id = journal::new_id("sync");
    let mut one = Journal::begin(&repo, id.clone(), "sync", &fx.path, "");
    one.prepare_ref(&repo, "refs/heads/a", Some(a), None, true, "w")
        .unwrap();
    let mut two = Journal::begin(&repo, id.clone(), "sync", &fx.path, "");
    let err = two
        .prepare_ref(&repo, "refs/heads/b", Some(a), None, true, "w")
        .unwrap_err();
    assert!(err.contains("already used"), "{err}");
    let rec = journal::load(&repo, &id).unwrap().unwrap();
    assert_eq!(rec.refs.len(), 1);
    assert_eq!(rec.refs[0].name, "refs/heads/a");
    assert!(rec.refs[0].moved);
    assert_eq!(rec.refs[0].worktree, "w");
}

#[test]
fn a_record_that_is_not_ours_is_refused() {
    let fx = Fx::new();
    let repo = fx.repo();
    let dir = journal::dir_of(&repo);
    std::fs::create_dir_all(&dir).unwrap();
    let id = "tidy-20261111T123456Z-0a1b";
    let bad = [
        r#"{"type":"operation","id":"tidy-20261111T123456Z-ffff","refs":[]}"#,
        r#"{"type":"sync","id":"tidy-20261111T123456Z-0a1b","refs":[]}"#,
        r#"{"type":"operation","id":"tidy-20261111T123456Z-0a1b","refs":[{"n":1,"ref":"HEAD"}]}"#,
        r#"{"type":"operation","id":"tidy-20261111T123456Z-0a1b","refs":[{"n":1,"ref":"refs/heads/a","before":"XYZ"}]}"#,
        "not json",
    ];
    for text in bad {
        std::fs::write(dir.join(format!("{id}.json")), text).unwrap();
        assert!(journal::load(&repo, id).is_err(), "{text}");
    }
    assert!(journal::load(&repo, "../escape").is_err());
}

fn old_record(repo: &gix::Repository, fx: &Fx, n: u32, started_us: u64) -> String {
    let a = oid(fx, n);
    let id = format!("tidy-20260101T0000{:02}Z-{:04x}", n % 60, n);
    let mut j = Journal::begin(repo, id.clone(), "tidy", Path::new("/w"), "");
    j.rec.started_us = started_us;
    let i = j
        .prepare_ref(repo, &format!("refs/heads/b{n}"), Some(a), None, false, "")
        .unwrap();
    j.finish_ref(repo, i, STATE_COMPLETED, None).unwrap();
    j.finish().unwrap();
    id
}

#[test]
fn retention_drops_old_records_beyond_the_newest_fifty_and_their_holds() {
    let fx = Fx::new();
    let repo = fx.repo();
    let now = 1_800_000_000u64;
    let day = 86_400u64 * 1_000_000;
    // 5 records older than 30 days, then 50 recent ones, then one 31 days old that is newer than the first five
    let mut old = Vec::new();
    for n in 0..5 {
        old.push(old_record(
            &repo,
            &fx,
            n,
            now * 1_000_000 - 40 * day + u64::from(n),
        ));
    }
    let mut recent = Vec::new();
    for n in 5..55 {
        recent.push(old_record(
            &repo,
            &fx,
            n,
            now * 1_000_000 - day + u64::from(n),
        ));
    }
    let gone = journal::retain(&repo, now);
    assert_eq!(gone.len(), 5, "{gone:?}");
    for id in &old {
        assert!(journal::load(&repo, id).unwrap().is_none());
        assert!(refs_below(&repo, &format!("refs/stw/op/{id}/")).is_empty());
    }
    for id in &recent {
        assert!(journal::load(&repo, id).unwrap().is_some());
    }
}

#[test]
fn retention_keeps_the_newest_fifty_whatever_their_age_and_all_recent_ones() {
    let fx = Fx::new();
    let repo = fx.repo();
    let now = 1_800_000_000u64;
    let day = 86_400u64 * 1_000_000;
    // 40 records, all 100 days old: kept (fewer than 50)
    for n in 0..40 {
        old_record(&repo, &fx, n, now * 1_000_000 - 100 * day + u64::from(n));
    }
    assert!(journal::retain(&repo, now).is_empty());
    // 20 recent ones: the 60 records are more than 50, the 10 oldest are 100 days old and go
    for n in 40..60 {
        old_record(&repo, &fx, n, now * 1_000_000 - day + u64::from(n));
    }
    assert_eq!(journal::retain(&repo, now).len(), 10);
    assert_eq!(journal::list(&repo).unwrap().len(), 50);
}

#[test]
fn retention_never_drops_a_record_younger_than_thirty_days() {
    let fx = Fx::new();
    let repo = fx.repo();
    let now = 1_800_000_000u64;
    let day = 86_400u64 * 1_000_000;
    // 52 records, the oldest one 29 days old: more than 50, but none is 30 days old
    for n in 0..52 {
        old_record(&repo, &fx, n, now * 1_000_000 - 29 * day + u64::from(n));
    }
    assert!(journal::retain(&repo, now).is_empty());
    assert_eq!(journal::list(&repo).unwrap().len(), 52);
}

#[test]
fn retention_removes_holds_without_a_record_that_are_a_day_old_and_keeps_young_ones() {
    let fx = Fx::new();
    let repo = fx.repo();
    let a = oid(&fx, 1);
    let now = journal::now_secs();
    let old = "tidy-20200101T000000Z-aaaa";
    let young = journal::new_id("tidy");
    for id in [old, young.as_str()] {
        journal::create_hold(&repo, &journal::hold_before(id, 1, "refs/heads/main"), a).unwrap();
    }
    // a record that owns its hold is never swept
    let owned = old_record(&repo, &fx, 7, 1);
    journal::retain(&repo, now);
    let held = refs_below(&repo, "refs/stw/op/");
    assert!(!held.iter().any(|r| r.contains(old)), "{held:?}");
    assert!(held.iter().any(|r| r.contains(&young)), "{held:?}");
    assert!(held.iter().any(|r| r.contains(&owned)), "{held:?}");
}

/// A record of `command` that names `undo_of`.
fn linked_record(
    repo: &gix::Repository,
    fx: &Fx,
    n: u32,
    command: &str,
    undo_of: &str,
    started_us: u64,
) -> String {
    let a = oid(fx, n);
    let id = format!("{command}-20260102T0000{:02}Z-{:04x}", n % 60, n);
    let mut j = Journal::begin(repo, id.clone(), command, Path::new("/w"), undo_of);
    j.rec.started_us = started_us;
    let i = j
        .prepare_ref(repo, &format!("refs/heads/b{n}"), Some(a), None, false, "")
        .unwrap();
    j.finish_ref(repo, i, STATE_COMPLETED, None).unwrap();
    j.finish().unwrap();
    id
}

#[test]
fn retention_keeps_the_operation_and_the_undo_behind_a_kept_undo_or_redo() {
    let fx = Fx::new();
    let repo = fx.repo();
    let now = 1_800_000_000u64;
    let day = 86_400u64 * 1_000_000;
    let t = now * 1_000_000;
    // the operation and its undo are 40 days old; 55 recent records come after them; the redo is the newest
    let op = old_record(&repo, &fx, 0, t - 40 * day);
    let undo = linked_record(&repo, &fx, 1, "undo", &op, t - 40 * day + 1);
    let lone = old_record(&repo, &fx, 2, t - 40 * day + 2);
    for n in 3..58 {
        old_record(&repo, &fx, n, t - day + u64::from(n));
    }
    // no kept record names them: both go (and the unrelated old one too)
    let gone = journal::retain(&repo, now);
    assert!(
        gone.contains(&op) && gone.contains(&undo) && gone.contains(&lone),
        "{gone:?}"
    );

    // the same with a redo among the newest: the redo keeps its undo, the undo keeps its operation
    let fx = Fx::new();
    let repo = fx.repo();
    let op = old_record(&repo, &fx, 0, t - 40 * day);
    let undo = linked_record(&repo, &fx, 1, "undo", &op, t - 40 * day + 1);
    let lone = old_record(&repo, &fx, 2, t - 40 * day + 2);
    for n in 3..57 {
        old_record(&repo, &fx, n, t - day + u64::from(n));
    }
    let redo = linked_record(&repo, &fx, 57, "redo", &undo, t - 1);
    let gone = journal::retain(&repo, now);
    assert_eq!(
        gone,
        vec![lone.clone()],
        "only the unrelated old record goes: {gone:?}"
    );
    for id in [&op, &undo, &redo] {
        assert!(journal::load(&repo, id).unwrap().is_some(), "{id}");
        assert!(
            !refs_below(&repo, &format!("refs/stw/op/{id}/")).is_empty(),
            "the holds of {id} stay"
        );
    }
    assert!(refs_below(&repo, &format!("refs/stw/op/{lone}/")).is_empty());
}

#[test]
fn the_record_carries_the_version_with_the_build_revision() {
    let fx = Fx::new();
    let repo = fx.repo();
    let j = Journal::begin(&repo, journal::new_id("absorb"), "absorb", &fx.path, "");
    let expected =
        stw::version::format_version(env!("CARGO_PKG_VERSION"), option_env!("STW_BUILD_REV"));
    assert_eq!(j.rec.version, expected);
    assert_eq!(j.rec.to_json()["version"], expected);
    // a version with build metadata reads back as written
    let mut rec = j.rec.clone();
    rec.version = "0.7.0-dev+ab12cd34.dirty".into();
    let text = serde_json::to_string(&rec.to_json()).unwrap();
    let back = journal::Record::parse(&text, &rec.id).unwrap();
    assert_eq!(back.version, "0.7.0-dev+ab12cd34.dirty");
}

/// An operation on the HEAD of a worktree, with the holds of both values.
fn head_record(repo: &gix::Repository, fx: &Fx, n: u32, started_us: u64) -> String {
    let (a, b) = (oid(fx, n), oid(fx, n + 1000));
    let id = format!("commit-20260103T0000{:02}Z-{:04x}", n % 60, n);
    let mut j = Journal::begin(repo, id.clone(), "commit", Path::new("/w"), "");
    j.rec.started_us = started_us;
    let i = j
        .prepare_ref(repo, "HEAD", Some(a), None, false, "/w")
        .unwrap();
    j.finish_ref(repo, i, STATE_COMPLETED, Some(b)).unwrap();
    j.finish().unwrap();
    id
}

#[test]
fn retention_drops_the_records_and_holds_of_a_worktree_head_too() {
    let fx = Fx::new();
    let repo = fx.repo();
    let now = 1_800_000_000u64;
    let day = 86_400u64 * 1_000_000;
    let old = head_record(&repo, &fx, 1, now * 1_000_000 - 40 * day);
    for n in 0..50 {
        old_record(&repo, &fx, n + 2, now * 1_000_000 - day + u64::from(n));
    }
    assert_eq!(
        refs_below(&repo, &format!("refs/stw/op-head/{old}/")).len(),
        2
    );
    assert_eq!(journal::retain(&repo, now), [old.clone()]);
    assert!(journal::load(&repo, &old).unwrap().is_none());
    assert!(refs_below(&repo, "refs/stw/op-head/").is_empty());
}

#[test]
fn orphan_holds_of_a_worktree_head_are_swept_and_owned_ones_stay() {
    let fx = Fx::new();
    let repo = fx.repo();
    let a = oid(&fx, 1);
    let orphan = "commit-20200101T000000Z-aaaa";
    journal::create_hold(&repo, &journal::hold_before(orphan, 1, "HEAD"), a).unwrap();
    let owned = head_record(&repo, &fx, 7, journal::now_secs() * 1_000_000);
    // a damaged record still owns its holds
    let damaged = "commit-20200101T000000Z-bbbb";
    journal::create_hold(&repo, &journal::hold_before(damaged, 1, "HEAD"), a).unwrap();
    std::fs::write(
        journal::dir_of(&repo).join(format!("{damaged}.head.json")),
        "{",
    )
    .unwrap();
    journal::retain(&repo, journal::now_secs());
    let held = refs_below(&repo, "refs/stw/op-head/");
    assert!(!held.iter().any(|r| r.contains(orphan)), "{held:?}");
    assert!(held.iter().any(|r| r.contains(&owned)), "{held:?}");
    assert!(held.iter().any(|r| r.contains(damaged)), "{held:?}");
}
