//! `stw data`: records under refs/stw/data in a throwaway repository.
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::change::{fixture, git};

/// `stw data ARGS --json` or `stw push ARGS --json` with `input` on standard input; the exit code and the document.
pub(crate) fn data(dir: &Path, args: &[&str], input: &str) -> (i32, Value) {
    assert!(dir.is_absolute(), "unconfined");
    let mut child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .args((args.first() != Some(&"push")).then_some("data"))
        .args(args)
        .arg("--json")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // A refused append can exit before reading stdin. Check its response below.
    let mut pipe = child.stdin.take().unwrap();
    if let Err(error) = pipe.write_all(input.as_bytes()) {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    drop(pipe);
    let out = child.wait_with_output().unwrap();
    let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    (out.status.code().unwrap(), doc)
}

#[test]
fn events_are_appended_read_and_listed() {
    let fx = fixture();
    let (code, doc) = data(
        &fx.path,
        &["append", "decisions", "D-1"],
        r#"{"title":"first","n":1}"#,
    );
    assert_eq!(doc["schema_version"], 5);
    assert_eq!(doc["command"], "data append");
    assert_eq!(doc["outcome"], "done");
    assert_eq!(doc["writes"], json!(["local-refs"]));
    let item = &doc["data"]["items"][0];
    assert_eq!(item["repo"], ".");
    assert_eq!(item["dry_run"], false);
    assert_eq!(item["changes"], json!([]));
    assert_eq!(
        (code, doc["data"]["items"][0]["event"].clone()),
        (0, json!(1)),
        "{doc}"
    );
    let (_, doc) = data(
        &fx.path,
        &["append", "decisions", "D-1"],
        r#"{"state":"superseded"}"#,
    );
    assert_eq!(doc["data"]["items"][0]["event"], 2, "{doc}");
    let (code, doc) = data(&fx.path, &["read", "decisions", "D-1"], "");
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["data"]["events"],
        json!([{"n": 1, "title": "first"}, {"state": "superseded"}])
    );
    let (_, doc) = data(&fx.path, &["read", "decisions", "D-1", "--event", "2"], "");
    assert_eq!(doc["data"]["events"], json!([{"state": "superseded"}]));
    assert_eq!(doc["data"].get("decision"), Some(&Value::Null));
    let (exit, refused) = data(&fx.path, &["read", "decisions", "D-1", "--event", "99"], "");
    assert_ne!(exit, 0, "{refused}");
    assert_eq!(
        refused["error"]["next"][0]["command"], "stw data read decisions D-1",
        "{refused}"
    );
    data(&fx.path, &["append", "backlog", "B-7"], "{}");
    let (_, doc) = data(&fx.path, &["list"], "");
    assert_eq!(doc["outcome"], "listed");
    assert_eq!(doc["data"]["total"], 2);
    assert_eq!(doc["data"]["next_cursor"], Value::Null);
    assert_eq!(
        doc["data"]["items"],
        json!([{"category": "backlog", "id": "B-7"}, {"category": "decisions", "id": "D-1"}])
    );
    let (_, doc) = data(&fx.path, &["list", "decisions"], "");
    assert_eq!(
        doc["data"]["items"],
        json!([{"category": "decisions", "id": "D-1"}])
    );
    // the ref is the record, there is no branch and the work tree is untouched
    assert!(!git(&fx.path, &["for-each-ref", "refs/stw/data/decisions/D-1"]).is_empty());
    assert_eq!(git(&fx.path, &["branch", "--list"]).lines().count(), 1);
    assert_eq!(git(&fx.path, &["status", "--porcelain"]), "");
}

#[test]
fn bad_input_is_refused_and_writes_nothing() {
    let fx = fixture();
    for (args, input, code) in [
        (vec!["append", "nope", "x"], "{}", "invalid-data-record"),
        (
            vec!["append", "backlog", "a/b"],
            "{}",
            "invalid-data-record",
        ),
        (vec!["append", "backlog", "x"], "[1]", "invalid-data-record"),
        (vec!["append", "backlog", "x"], "not json", "invalid-event"),
        (vec!["read", "changes", "x"], "", "not-found"),
    ] {
        let (exit, doc) = data(&fx.path, &args, input);
        assert_ne!(exit, 0, "{args:?}");
        assert_eq!(doc["schema_version"], 5);
        assert_eq!(doc["outcome"], "refused");
        assert_eq!(doc["data"], Value::Null);
        assert_eq!(doc["error"]["code"], code, "{args:?}: {doc}");
    }
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/data"]), "");
}

#[test]
fn append_refuses_the_changes_category() {
    // only land writes changes/<ID> (D-20261220-80); a hand-made event would diverge from it
    let fx = fixture();
    let (exit, doc) = data(&fx.path, &["append", "changes", "K7M39QW2X4TB0"], "{}");
    assert_ne!(exit, 0, "{doc}");
    assert_eq!(doc["error"]["code"], "changes-are-written-by-land", "{doc}");
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/data"]), "");
    // the other public categories stay open to append
    let (exit, _) = data(&fx.path, &["append", "backlog", "B-1"], "{}");
    assert_eq!(exit, 0);
}

#[test]
fn a_left_over_record_lock_is_named_without_removing_it() {
    let fx = fixture();
    let record = "refs/stw/data/backlog/LOCKED";
    assert_eq!(data(&fx.path, &["append", "backlog", "LOCKED"], "{}").0, 0);
    let before = git(&fx.path, &["rev-parse", record]);
    let lock = fx.path.join(".git").join(format!("{record}.lock"));
    std::fs::write(&lock, "fixture lock\n").unwrap();
    let packed = fx.path.join(".git/packed-refs.lock");
    std::fs::write(&packed, "packed fixture\n").unwrap();
    let (code, doc) = data(&fx.path, &["append", "backlog", "LOCKED"], r#"{"n":1}"#);
    assert_ne!(code, 0, "{doc}");
    assert_eq!(doc["error"]["code"], "moved-since", "{doc}");
    let message = doc["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("LOCKED.lock")
            && message.contains("packed-refs.lock")
            && message.contains("no stw or git"),
        "{message}"
    );
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), "fixture lock\n");
    assert_eq!(
        std::fs::read_to_string(&packed).unwrap(),
        "packed fixture\n"
    );
    assert_eq!(git(&fx.path, &["rev-parse", record]), before);
}

#[test]
fn integral_json_numbers_have_the_same_canonical_bytes_regardless_of_spelling() {
    let fx = fixture();
    let (code, doc) = data(
        &fx.path,
        &["append", "backlog", "NUMBERS"],
        r#"{"a":[1.0,1E+2,-0.0,0.125],"big":18446744073709551615,"negative":-9223372036854775808,"upper":18446744073709551616.0}"#,
    );
    assert_eq!(code, 0, "{doc}");
    let saved = git(
        &fx.path,
        &["show", "refs/stw/data/backlog/NUMBERS:000001.json"],
    );
    assert_eq!(saved, serde_json::to_string_pretty(&json!({"a": [json!(1),json!(100),json!(0),json!(0.125)],"big": u64::MAX,"negative": i64::MIN,"upper":18446744073709551616.0_f64})).unwrap());
}

/// Add an event to a disposable legacy record made before the append limit.
pub(crate) fn legacy_large_event(dir: &Path, id: &str) {
    let name = format!("refs/stw/data/backlog/{id}");
    let previous = git(dir, &["rev-parse", &name]);
    git(dir, &["read-tree", &previous]);
    let body = json!({"x": "x".repeat(1024 * 1024)});
    std::fs::write(
        dir.join("000002.json"),
        serde_json::to_string_pretty(&body).unwrap() + "\n",
    )
    .unwrap();
    git(dir, &["add", "000002.json"]);
    let tree = git(dir, &["write-tree"]);
    let tip = git(
        dir,
        &["commit-tree", &tree, "-p", &previous, "-m", "legacy record"],
    );
    git(dir, &["update-ref", &name, &tip, &previous]);
}

#[test]
fn append_checks_the_total_before_writing_objects_or_refs() {
    let fx = fixture();
    let event = json!({"x": "x".repeat(512 * 1024)}).to_string();
    assert_eq!(data(&fx.path, &["append", "backlog", "BOUND"], &event).0, 0);
    let name = "refs/stw/data/backlog/BOUND";
    let before = git(&fx.path, &["rev-parse", name]);
    let objects = git(&fx.path, &["count-objects", "-v"]);
    let (code, doc) = data(&fx.path, &["append", "backlog", "BOUND"], &event);
    assert_ne!(code, 0, "{doc}");
    let message = doc["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("1048576") && message.contains("1048604"),
        "{message}"
    );
    assert_eq!(git(&fx.path, &["rev-parse", name]), before);
    assert_eq!(git(&fx.path, &["count-objects", "-v"]), objects);
}

#[test]
fn old_workspace_nits_follow_the_store_only_when_public_and_first_opened() {
    let fx = fixture();
    let workspace = tempfile::tempdir().unwrap();
    git(workspace.path(), &["init", "-q"]);
    let project = workspace.path().join("projects/demo");
    std::fs::create_dir_all(project.parent().unwrap()).unwrap();
    std::fs::rename(&fx.path, &project).unwrap();
    let head = git(&project, &["rev-parse", "HEAD"]);
    git(
        workspace.path(),
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},projects/demo"),
        ],
    );
    let append = |id: &str, event: Value| {
        let (code, doc) = data(&project, &["append", "debt-ledger", id], &event.to_string());
        assert_eq!(code, 0, "{doc}");
    };
    let get = |id: &str| data(&project, &["read", "debt-ledger", id], "").1;
    let opened = json!({"type":"opened", "repo":"workspace", "file":"file.rs", "text":"fix", "source":"review"});
    append("N1", opened.clone());
    let public = get("N1");
    assert_eq!(public["data"]["events"][0], opened);
    assert_eq!(public["data"]["nit"]["repo"], "projects/demo");
    append("N1", json!({"type":"moved", "repo":"workspace"}));
    assert_eq!(get("N1")["data"]["nit"]["repo"], ".");
    let mut private = opened;
    private["private"] = json!(true);
    append("N2", private);
    assert_eq!(get("N2")["data"]["nit"]["repo"], ".");
}

#[test]
fn data_read_projects_decisions_and_nits_without_replacing_the_events() {
    let fx = fixture();
    let append = |category: &str, id: &str, event: Value| {
        let (exit, report) = data(&fx.path, &["append", category, id], &event.to_string());
        assert_eq!(exit, 0, "{report}");
    };
    let opened = json!({
        "type":"opened", "date":"2026-12-28", "by":"agent:writer", "status":"proposed",
        "scope":"cli", "text":"old", "source":"meeting", "replaces":"D-1"
    });
    append("decisions", "D-2", opened.clone());
    append(
        "decisions",
        "D-2",
        json!({"type":"corrected","field":"text","value":"new"}),
    );
    append(
        "decisions",
        "D-2",
        json!({"type":"status","status":"decided"}),
    );
    let (_, decided) = data(&fx.path, &["read", "decisions", "D-2"], "");
    assert_eq!(decided["data"]["decision"]["status"], "decided");
    assert_eq!(decided["data"]["decision"]["by"], "owner");
    append(
        "decisions",
        "D-2",
        json!({"type":"superseded","by_id":"D-3"}),
    );
    let (_, report) = data(&fx.path, &["read", "decisions", "D-2"], "");
    assert_eq!(report["outcome"], "shown");
    assert_eq!(report["data"]["events"][0], opened);
    assert_eq!(
        report["data"]["decision"],
        json!({"id":"D-2","date":"2026-12-28",
        "by":"owner","status":"superseded","scope":"cli","text":"new","source":"meeting",
        "replaces":["D-1"],"replaced_by":["D-3"]})
    );
    assert_eq!(report["data"]["nit"], Value::Null);
    let (_, single) = data(&fx.path, &["read", "decisions", "D-2", "--event", "1"], "");
    assert_eq!(single["data"]["events"], json!([opened]));
    assert_eq!(single["data"]["decision"], Value::Null);
    append("decisions", "old", json!({"title":"historical format"}));
    let (exit, raw) = data(&fx.path, &["read", "decisions", "old"], "");
    assert_eq!(exit, 0, "{raw}");
    assert_eq!(
        raw["data"]["events"],
        json!([{"title":"historical format"}])
    );
    assert_eq!(raw["data"].get("decision"), Some(&Value::Null));
    let opened = json!({"type":"opened", "repo":"workspace", "file":"doc.md", "kind":"doc",
        "text":"fix root", "source":"review"});
    append("debt-ledger", "N0", opened.clone());
    let (_, root) = data(&fx.path, &["read", "debt-ledger", "N0"], "");
    assert_eq!(root["data"]["events"][0], opened);
    assert_eq!(root["data"]["nit"]["repo"], ".");
    append(
        "debt-ledger",
        "N0",
        json!({"type":"moved", "repo":"nested", "file":"a"}),
    );
    append(
        "debt-ledger",
        "N0",
        json!({"type":"moved", "repo":"workspace", "file":"b"}),
    );
    let (_, moved) = data(&fx.path, &["read", "debt-ledger", "N0"], "");
    assert_eq!(moved["data"]["nit"]["repo"], ".");
    assert_eq!(moved["data"]["events"][2]["repo"], "workspace");
    append(
        "debt-ledger",
        "N1",
        json!({"type":"opened","repo":"src","file":"a","text":"fix",
        "kind":"test","source":"review","private":true}),
    );
    append("debt-ledger", "N1", json!({"type":"kind","kind":"doc"}));
    append(
        "debt-ledger",
        "N1",
        json!({"type":"moved","file":"b","repo":"lib"}),
    );
    append("debt-ledger", "N1", json!({"type":"done"}));
    let (_, report) = data(&fx.path, &["read", "debt-ledger", "N1"], "");
    assert_eq!(
        report["data"]["nit"],
        json!({"id":"N1","repo":"lib","file":"b","kind":"doc",
        "state":"done","text":"fix","source":"review","private":true})
    );
    assert_eq!(report["data"]["decision"], Value::Null);
}
