//! Public steps are not the presentation rows used by the terminal.
use crate::common::{FixtureCommand as _, Fx};
use serde_json::{json, Value};
use std::process::Command;

fn run(fx: &Fx, args: &[&str]) -> Value {
    let home = crate::common::tempdir();
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("HOME", home.path())
        .current_dir(&fx.path)
        .env("PATH", "/nonexistent")
        .arg("oplog")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["schema_version"], 5);
    if args[0] == "operations" {
        assert_eq!(doc["outcome"], "listed");
        assert!(doc["data"].get("next_cursor").is_some());
        assert_eq!(doc["data"]["items"][0]["repo"], ".");
    } else {
        assert_eq!(doc["data"]["repo"], ".");
        assert_eq!(doc["outcome"], "listed");
    }
    assert!(doc["data"].get("next_cursor").is_some());
    assert!(doc["data"].get("total").is_some());
    let schema = match args[0] {
        "operations" => stw_model::schema::oplog_operations(true),
        "timeline" => stw_model::schema::oplog_timeline(true),
        "evolog" => stw_model::schema::oplog_evolog(true),
        _ => unreachable!(),
    };
    jsonschema::validator_for(&schema)
        .unwrap()
        .validate(&doc)
        .unwrap();
    doc
}

#[test]
fn timeline_has_stable_clone_ids_sources_and_an_expiry_gap() {
    let fx = Fx::new();
    let many = "a".repeat(40);
    let next = "b".repeat(40);
    let last = "c".repeat(40);
    let zero = "0".repeat(40);
    let first = format!(
        "{many} {next} Joe <j@example.org> 1700000000 +0000\treset: keep this entire message {}\n",
        "q".repeat(410)
    );
    let second = format!("{next} {last} Joe <j@example.org> 1700000100 +0000\tcommit: hello\n");
    fx.write(".git/logs/refs/heads/topic", &format!("{first}{second}"));
    fx.write(".git/stw/oplog/refs.log",&format!("2023-11-14T22:13:20Z\t{many}\t{next}\trefs/heads/topic\tref-transaction\tmain\n2023-11-14T22:16:00Z\t{last}\t{zero}\trefs/heads/gone\tref-transaction\tmain\n"));
    let first_read = run(&fx, &["timeline"]);
    let items = first_read["data"]["items"].as_array().unwrap();
    let row = items.iter().find(|x| x["moves"][0]["new"] == next).unwrap();
    assert!(items
        .windows(2)
        .all(|p| p[0]["at"].as_str() >= p[1]["at"].as_str()));
    assert_eq!(row["scope"], "clone");
    assert_eq!(row["sources"], json!(["reflog", "hook"]));
    assert_eq!(row["moves"][0]["old"], many);
    assert_eq!(row["moves"][0]["ref"], "refs/heads/topic");
    assert_eq!(row["text"], first.split_once('\t').unwrap().1.trim_end());
    assert_eq!(row["gap"], "truncated");
    assert!(row["id"].as_str().unwrap().starts_with("s-"));
    let gone = items
        .iter()
        .find(|x| x["moves"][0]["ref"] == "refs/heads/gone")
        .unwrap();
    assert_eq!(gone["sources"], json!(["hook"]));
    assert!(gone["moves"][0]["new"].is_null());
    let kept = items.iter().find(|x| x["moves"][0]["new"] == last).unwrap();
    let again = run(&fx, &["timeline"]);
    assert_eq!(first_read["data"]["items"], again["data"]["items"]);
    fx.write(".git/logs/refs/heads/topic", &second);
    fx.write(".git/stw/oplog/refs.log", "");
    let now = run(&fx, &["timeline"]);
    let current = now["data"]["items"].as_array().unwrap();
    assert!(!current.iter().any(|x| x["id"] == row["id"]));
    let still = current.iter().find(|x| x["id"] == kept["id"]).unwrap();
    assert_eq!(still["gap"], "truncated");
}

#[test]
fn evolog_preserves_true_split_edges_in_a_depth_first_walk() {
    let fx = Fx::new();
    let root = "a".repeat(40);
    let left = "b".repeat(40);
    let right = "c".repeat(40);
    let tip = "d".repeat(40);
    let mut log = String::new();
    for (old, new) in [(&root, &left), (&left, &tip), (&right, &tip)] {
        log.push_str(&format!(
            "2023-11-14T22:13:20Z\tamend\t{old}\t{new}\t-\t-\n"
        ));
    }
    fx.write(".git/stw/oplog/rewrites.log", &log);
    let v = run(&fx, &["evolog", &tip]);
    let steps = v["data"]["items"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[2]["head"], json!({"old":right,"new":tip}));
    assert_eq!(steps[2]["sources"], json!(["hook"]));
    assert_eq!(steps[2]["scope"], "clone");
}

#[test]
fn same_second_moves_keep_distinct_ids_and_an_invalid_row_leaves_a_gap() {
    let fx = Fx::new();
    let a = "a".repeat(40);
    let b = "b".repeat(40);
    let row = |o: &str, n: &str| format!("{o} {n} A <a@example.org> 1700000000 +0000\treset: x\n");
    let file = ".git/logs/refs/heads/topic";
    fx.write(
        file,
        &format!("{}{}{}", row(&a, &b), row(&b, &a), row(&a, &b)),
    );
    let doc = run(&fx, &["timeline"]);
    let steps = doc["data"]["items"].as_array().unwrap();
    assert_eq!(steps.len(), 3);
    assert_ne!(steps[0]["id"], steps[2]["id"]);
    let bytes = format!("{}{}", row(&a, &b), row(&b, &a));
    let mut broken = bytes.into_bytes();
    let second = broken.iter().position(|&b| b == b'\t').unwrap();
    broken[second + 1] = 0xff;
    std::fs::write(fx.path.join(file), broken).unwrap();
    let second = run(&fx, &["timeline"]);
    assert_eq!(second["data"]["items"].as_array().unwrap().len(), 2);
    let unreadable = second["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["moves"][0]["new"] == b)
        .unwrap();
    assert_eq!(unreadable["text"], "");
    assert!(second["data"]["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["kind"] == "invalid-utf8"));
}

#[test]
fn journal_steps_do_not_depend_on_an_existing_reflog_or_hook() {
    let fx = Fx::new();
    let repo = fx.repo();
    let old = fx.commit(None, &[("file", Some("old"))], "original");
    let new = fx.commit(None, &[("file", Some("new"))], "replacement");
    fx.branch("topic", new);
    let id = stw::journal::new_id("amend");
    let mut journal = stw::journal::Journal::begin(&repo, id.clone(), "amend", &fx.path, "");
    journal.rec.started.clear();
    journal.rec.started_us = 1_700_000_000_000_000;
    journal
        .prepare_ref(&repo, "refs/heads/topic", Some(old), Some(new), false, "")
        .unwrap();
    journal
        .finish_ref(&repo, 0, stw::journal::STATE_COMPLETED, Some(new))
        .unwrap();
    journal.finish().unwrap();
    let folder = stw::journal::dir_of(&repo);
    std::fs::write(
        folder.join(format!("{}.json", stw::journal::new_id("amend"))),
        b"broken",
    )
    .unwrap();
    let listed = run(&fx, &["operations"]);
    assert_eq!(listed["data"]["total"], 2);
    assert_eq!(listed["data"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["notices"][0]["code"], "journal-record-damaged");
    let answer = run(&fx, &["timeline"]);
    assert_eq!(answer["notices"][0]["code"], "journal-record-damaged");
    assert!(answer["data"]["gaps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["kind"] == "damaged-journal"));
    let step = answer["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["operation"] == id)
        .unwrap();
    assert_eq!(step["at"], "2023-11-14T22:13:20Z");
    assert_eq!(step["sources"], json!(["stw"]));
    assert_eq!(step["worktree"], ".");
    assert_eq!(step["moves"][0]["old"], old.to_string());
    assert_eq!(step["left_behind"], json!({"count":1,"kind":"replaced"}));
}

#[test]
fn history_input_errors_use_the_same_envelope_even_before_opening_a_log() {
    let fx = Fx::new();
    for (name, argv) in [
        (
            "oplog timeline",
            vec!["oplog", "timeline", "--root", "no-such-root"],
        ),
        ("oplog evolog", vec!["oplog", "evolog", "oops-missing"]),
        (
            "oplog evolog",
            vec!["oplog", "evolog", "HEAD", "--limit", "0"],
        ),
        (
            "oplog operations",
            vec!["oplog", "operations", "-C", "no-such-root"],
        ),
        (
            "oplog hooks status",
            vec!["oplog", "hooks", "status", "--root", "no-such-root"],
        ),
        (
            "oplog hooks install",
            vec!["oplog", "hooks", "install", "--root", "no-such-root"],
        ),
        (
            "oplog hooks uninstall",
            vec!["oplog", "hooks", "uninstall", "--root", "no-such-root"],
        ),
    ] {
        let home = crate::common::tempdir();
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .fixture_env_clear()
            .current_dir(&fx.path)
            .env("HOME", home.path())
            .env("PATH", "/nonexistent")
            .args(&argv)
            .arg("--json")
            .output()
            .unwrap();
        assert!(!out.status.success());
        let reply: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{name} {e}: {}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(reply["schema_version"], 5);
        assert_eq!(reply["command"], name);
        assert!(reply["data"].is_null());
        assert_eq!(reply["writes"], json!([]));
        assert!(reply["error"]["code"].is_string());
        assert!(reply["error"]["message"].is_string());
        assert!(reply["error"]["next"].is_array());
    }
}

#[test]
fn the_normalized_journal_instant_also_drives_matching_and_order() {
    let fx = Fx::new();
    let repo = fx.repo();
    let old = fx.commit(None, &[], "first");
    let new = fx.commit(Some(old), &[], "second");
    let id = stw::journal::new_id("amend");
    let mut op = stw::journal::Journal::begin(&repo, id.clone(), "amend", &fx.path, "");
    op.rec.started = "2023-11-15T00:13:20.1+02:00".into();
    op.rec.started_us = 50;
    op.prepare_ref(&repo, "refs/heads/topic", Some(old), Some(new), false, "")
        .unwrap();
    op.finish_ref(&repo, 0, stw::journal::STATE_COMPLETED, Some(new))
        .unwrap();
    op.finish().unwrap();
    fx.write(
        ".git/logs/refs/heads/topic",
        &format!("{old} {new} A <a@example.org> 1700000000 +0000\tamend: test\n"),
    );
    let v = run(&fx, &["timeline", "--ref", "refs/heads/topic"]);
    let items = v["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["at"], "2023-11-14T22:13:20.1Z");
    assert_eq!(items[0]["sources"], json!(["stw", "reflog"]));
    assert_eq!(items[0]["operation"], id);
}

#[test]
fn filtered_timeline_does_not_assert_a_false_left_behind_count() {
    let fx = Fx::new();
    let a = fx.commit(None, &[], "a");
    let b = fx.commit(Some(a), &[], "b");
    let c = fx.commit(Some(b), &[], "c");
    fx.branch("a", a);
    fx.branch("b", c);
    let zero = "0".repeat(40);
    fx.write(".git/logs/refs/heads/a", &format!("{zero} {c} A <a@b> 1700000000 +0000\tbranch: create\n{c} {a} A <a@b> 1700000001 +0000\treset: a\n"));
    fx.write(
        ".git/logs/refs/heads/b",
        &format!("{zero} {c} A <a@b> 1700000002 +0000\tbranch: create\n"),
    );
    let all = run(&fx, &["timeline"]);
    let find = |doc: Value| {
        doc["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| {
                row["moves"][0]["old"] == c.to_string() && row["moves"][0]["new"] == a.to_string()
            })
            .unwrap()
            .clone()
    };
    let unfiltered = find(all);
    assert_eq!(
        unfiltered["left_behind"],
        json!({"count":2,"kind":"replaced"})
    );
    let filtered = find(run(&fx, &["timeline", "--ref", "refs/heads/a"]));
    assert_eq!(filtered["id"], unfiltered["id"]);
    assert!(filtered["left_behind"]["count"].is_null(), "{filtered}");
}

#[test]
fn ambiguous_duplicate_reflog_moves_do_not_merge_with_one_journal_step() {
    let fx = Fx::new();
    let repo = fx.repo();
    let old = fx.commit(None, &[], "old");
    let new = fx.commit(Some(old), &[], "new");
    let id = stw::journal::new_id("amend");
    let mut op = stw::journal::Journal::begin(&repo, id.clone(), "amend", &fx.path, "");
    op.rec.started = "2023-11-14T22:13:20Z".into();
    op.prepare_ref(&repo, "refs/heads/topic", Some(old), Some(new), false, "")
        .unwrap();
    op.finish_ref(&repo, 0, stw::journal::STATE_COMPLETED, Some(new))
        .unwrap();
    op.finish().unwrap();
    let row = format!("{old} {new} A <a@b> 1700000000 +0000\tamend: test\n");
    fx.write(".git/logs/refs/heads/topic", &row.repeat(2));
    let doc = run(&fx, &["timeline", "--ref", "refs/heads/topic"]);
    let items = doc["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{items:?}");
    assert_eq!(items.iter().filter(|row| row["operation"] == id).count(), 1);
    assert_eq!(
        items
            .iter()
            .filter(|row| row["sources"] == json!(["reflog"]))
            .count(),
        2
    );
}
#[test]
fn a_truncated_newer_reflog_makes_older_counts_unknown() {
    let fx = Fx::new();
    let a = fx.commit(None, &[], "a");
    let b = fx.commit(Some(a), &[], "b");
    let zero = "0".repeat(40);
    fx.branch("a", b);
    fx.branch("b", b);
    fx.write(".git/logs/refs/heads/a", &format!("{zero} {a} A <a@b> 1700000000 +0000\tbranch: create\n{a} {b} A <a@b> 1700000002 +0000\tcommit: next\n"));
    fx.write(
        ".git/logs/refs/heads/b",
        &format!("{a} {b} A <a@b> 1700000001 +0000\treset: cut\n"),
    );
    let doc = run(&fx, &["timeline"]);
    let items = doc["data"]["items"].as_array().unwrap();
    let older = items
        .iter()
        .find(|row| row["moves"][0]["ref"] == "refs/heads/a" && row["moves"][0]["old"].is_null())
        .unwrap();
    assert!(older["left_behind"]["count"].is_null(), "{older}");
}

#[test]
fn uncovered_and_unknown_old_are_step_gaps() {
    let fx = Fx::new();
    let zero = "0".repeat(40);
    let a = "a".repeat(40);
    let b = "b".repeat(40);
    fx.write(
        ".git/stw/oplog/events-refhook.log",
        "2020-01-01T00:00:00Z\tinstall\n",
    );
    fx.write(".git/logs/refs/heads/a", &format!("{zero} {a} A <a@b> 1700000000 +0000\tbranch: create\n{a} {b} A <a@b> 1700000001 +0000\tcommit: next\n"));
    fx.write(
        ".git/stw/oplog/refs.log",
        &format!("2023-11-14T22:13:22Z\t{zero}\t{zero}\trefs/heads/gone\tref-transaction\tmain\n"),
    );
    let doc = run(&fx, &["timeline"]);
    let items = doc["data"]["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|row| row["moves"][0]["ref"] == "refs/heads/a"
                && row["moves"][0]["new"] == b
                && row["gap"] == "uncovered"),
        "{items:?}"
    );
    assert!(
        items
            .iter()
            .any(|row| row["moves"][0]["ref"] == "refs/heads/gone" && row["gap"] == "old-unknown"),
        "{items:?}"
    );
}

#[test]
fn head_and_branch_reflogs_are_separate_steps_for_the_same_event() {
    let fx = Fx::new();
    let zero = "0".repeat(40);
    let a = "a".repeat(40);
    let row = format!("{zero} {a} A <a@b> 1700000000 +0000\tcommit: example\n");
    fx.write(".git/logs/HEAD", &row);
    fx.write(".git/logs/refs/heads/a", &row);
    let doc = run(&fx, &["timeline"]);
    let items = doc["data"]["items"].as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|s| s["head"]["new"] == a && s["moves"] == json!([])),
        "{items:?}"
    );
    assert!(
        items
            .iter()
            .any(|s| s["head"]["new"].is_null() && s["moves"][0]["new"] == a),
        "{items:?}"
    );
}

#[test]
fn operations_keep_id_order_and_preserve_microsecond_order() {
    let fx = Fx::new();
    let repo = fx.repo();
    let old = fx.commit(None, &[], "old");
    let new = fx.commit(Some(old), &[], "new");
    let earlier = "amend-20231114T221320Z-ffffffffffff";
    let later = "amend-20231114T221320Z-000000000000";
    for (id, us) in [
        (earlier, 1_700_000_000_123_456),
        (later, 1_700_000_000_987_654),
    ] {
        let mut op = stw::journal::Journal::begin(&repo, id.into(), "amend", &fx.path, "");
        op.rec.started = "2023-11-14T22:13:20Z".into();
        op.rec.started_us = us;
        op.prepare_ref(&repo, "refs/heads/topic", Some(old), Some(new), false, "")
            .unwrap();
        op.finish_ref(&repo, 0, stw::journal::STATE_COMPLETED, Some(new))
            .unwrap();
        op.finish().unwrap();
    }
    let doc = run(&fx, &["operations"]);
    let items = doc["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], later);
    assert_eq!(items[1]["id"], earlier);
    assert_eq!(items[0]["at"], "2023-11-14T22:13:20.987654Z");
    assert_eq!(items[1]["at"], "2023-11-14T22:13:20.123456Z");
    assert!(items[0]["at"].as_str().unwrap() > items[1]["at"].as_str().unwrap());
}

#[test]
fn one_reflog_move_does_not_merge_with_two_journal_operations() {
    let fx = Fx::new();
    let repo = fx.repo();
    let old = fx.commit(None, &[], "old");
    let new = fx.commit(Some(old), &[], "new");
    for suffix in ["000000000000", "ffffffffffff"] {
        let id = format!("amend-20231114T221320Z-{suffix}");
        let mut op = stw::journal::Journal::begin(&repo, id, "amend", &fx.path, "");
        op.rec.started = "2023-11-14T22:13:20Z".into();
        op.rec.started_us = 1_700_000_000_000_000;
        op.prepare_ref(&repo, "refs/heads/topic", Some(old), Some(new), false, "")
            .unwrap();
        op.finish_ref(&repo, 0, stw::journal::STATE_COMPLETED, Some(new))
            .unwrap();
        op.finish().unwrap();
    }
    fx.write(
        ".git/logs/refs/heads/topic",
        &format!("{old} {new} A <a@b> 1700000000 +0000\tamend: test\n"),
    );
    let doc = run(&fx, &["timeline", "--ref", "refs/heads/topic"]);
    let items = doc["data"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "{items:?}");
    assert_eq!(
        items
            .iter()
            .filter(|s| s["sources"] == json!(["reflog"]))
            .count(),
        1
    );
    assert_eq!(
        items
            .iter()
            .filter(|s| s["sources"] == json!(["stw"]))
            .count(),
        2
    );
}
