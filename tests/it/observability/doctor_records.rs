//! Read-only record inventory in disposable fixture repositories.
use crate::common::{FixtureCommand as _, Fx};
use serde_json::Value;
use std::process::{Command, Output};

fn doctor(fx: &Fx, json: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .fixture_env_clear()
        .current_dir(&fx.path)
        .args(["doctor", "records"]);
    if json {
        command.arg("--json");
    }
    command.output().unwrap()
}

fn report(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).expect("doctor JSON report")
}

#[test]
fn doctor_records_clean_and_bounded_inventory() {
    let fx = Fx::new();
    let commit = fx.commit(None, &[], "retained commit");
    fx.branch("main", commit);
    fx.set_head("main");
    fx.checkout_head();
    for number in 1..=3000 {
        fx.set_ref(&format!("refs/stw/backup/{number}/1"), commit);
    }
    for id in [
        "sync-20261224T000000Z-abcd",
        "sync-20261224T000000Z-abcdef123456",
    ] {
        fx.set_ref(&format!("refs/stw/op/{id}/1"), commit);
        fx.set_ref(&format!("refs/stw/op-head/{id}/1-after"), commit);
    }
    let start = std::time::Instant::now();
    let output = doctor(&fx, true);
    println!("doctor 3004 refs (command elapsed): {:?}", start.elapsed());
    assert!(output.status.success(), "{output:?}");
    let doc = report(&output);
    let fields = doc
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        fields,
        [
            "schema_version",
            "complete",
            "ownership_checked",
            "refs_seen",
            "refs_checked",
            "unchecked_count",
            "incomplete_reason",
            "diagnostics"
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(doc["schema_version"], 1);
    assert_eq!(doc["complete"], true);
    assert_eq!(doc["refs_seen"], 3004);
    assert_eq!(doc["refs_checked"], 3004);
    assert_eq!(doc["unchecked_count"], 0);
    assert_eq!(doc["ownership_checked"], false);
}

#[test]
fn doctor_records_reports_generic_findings_and_continues() {
    let fx = Fx::new();
    let commit = fx.commit(None, &[], "private fixture message");
    fx.branch("main", commit);
    fx.set_head("main");
    fx.set_ref("refs/stw/backup/1/1", commit);
    fx.set_ref("refs/stw/changes/K7M39QW2X4TB/meta", commit);
    fx.set_ref("refs/stw/changes/K7M39QW2X4TB/head", commit);
    fx.set_ref("refs/stw/future/1", commit);
    let before = std::fs::read(fx.path.join(".git/HEAD")).unwrap();
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let doc = report(&output);
    assert_eq!(doc["complete"], false);
    assert_eq!(doc["refs_seen"], 4);
    let diagnostics = doc["diagnostics"].as_array().unwrap();
    for row in diagnostics {
        let fields = row
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(fields, ["ref", "code", "lost_kind"].into_iter().collect());
    }
    assert!(diagnostics.iter().any(|d| d["code"] == "schema-invalid"));
    assert!(diagnostics.iter().any(|d| d["code"] == "unsupported"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("private fixture message"));
    assert_eq!(before, std::fs::read(fx.path.join(".git/HEAD")).unwrap());
    let text = doctor(&fx, false);
    assert_eq!(text.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&text.stdout).contains("complete=false"));
}

#[test]
fn doctor_records_pairs_and_events() {
    let fx = Fx::new();
    let commit = fx.commit(None, &[], "head");
    fx.branch("main", commit);
    fx.set_head("main");
    let repo = fx.repo();
    let valid =
        format!(r#"{{"schema":1,"id":"K7M39QW2X4TB","facts":[{{"k":"base","v":"{commit}"}}]}}"#);
    let meta = repo.write_blob(valid.as_bytes()).unwrap().detach();
    fx.set_ref("refs/stw/recovery/K7M39QW2X4TB/meta", meta);
    fx.set_ref("refs/stw/recovery/K7M39QW2X4TB/head", commit);
    let event = fx.commit(None, &[("000001.json", Some("{\"n\":1}\n"))], "event");
    fx.set_ref("refs/stw/data/backlog/item", event);
    // Pack a harmless retained ref, without creating any external state.
    std::fs::write(
        fx.path.join(".git/packed-refs"),
        format!("# pack-refs with: sorted\n{commit} refs/stw/backup/1/1\n"),
    )
    .unwrap();
    let output = doctor(&fx, true);
    assert!(output.status.success(), "{output:?}");
    let doc = report(&output);
    assert_eq!(doc["refs_seen"], 4);
    assert_eq!(doc["refs_checked"], 4);

    let unknown = repo
        .write_blob(br#"{"schema":2,"id":"K7M39QW2X4TB","facts":[]}"#)
        .unwrap()
        .detach();
    fx.set_ref("refs/stw/recovery/K7M39QW2X4TB/meta", unknown);
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["complete"], false);
    assert_eq!(doc["unchecked_count"], 1);
    assert_eq!(doc["diagnostics"][0]["code"], "unsupported");
}

#[test]
fn doctor_records_dangling_partner_truncated_record_and_no_writes() {
    use std::{collections::BTreeMap, path::Path};
    fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, files);
                } else {
                    files.insert(
                        path.strip_prefix(root).unwrap().to_string_lossy().into(),
                        std::fs::read(path).unwrap(),
                    );
                }
            }
        }
        let mut files = BTreeMap::new();
        walk(root, root, &mut files);
        files
    }
    let fx = Fx::new();
    let commit = fx.commit(None, &[("tracked", Some("unchanged\n"))], "head");
    fx.branch("main", commit);
    fx.set_head("main");
    fx.checkout_head();
    fx.set_ref("refs/stw/changes/K7M39QW2X4TB/head", commit);
    let repo = fx.repo();
    let truncated = repo.write_blob(b"{\"schema\":").unwrap().detach();
    fx.set_ref("refs/stw/recovery/K7M39QW2X4TC/meta", truncated);
    let before = snapshot(&fx.path);
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["complete"], true);
    assert_eq!(doc["refs_checked"], 2);
    assert_eq!(doc["diagnostics"][0]["code"], "dangling");
    assert_eq!(doc["diagnostics"][1]["code"], "truncated");
    assert_eq!(before, snapshot(&fx.path));
}

#[test]
fn doctor_records_reads_writer_created_change_review_claim() {
    use crate::changes::change::{commit, fixture, json as change, start};
    let fx = fixture();
    let (id, worktree) = start(&fx.path);
    commit(&worktree, "note.txt", "note\n", "fixture work");
    change(&worktree, &["save", &id], 0);
    for args in [
        vec!["claim", &id, "--as", "author-1"],
        vec![
            "review",
            "start",
            &id,
            "--as",
            "author-1",
            "--reviewer",
            "reviewer-1",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let output = doctor(&fx, true);
    assert!(output.status.success(), "{output:?}");
    let doc = report(&output);
    assert!(doc["refs_checked"].as_u64().unwrap() >= 4);
    assert_eq!(doc["complete"], true);
}

#[test]
fn doctor_records_rejects_an_inconsistent_saved_sequence() {
    let fx = Fx::new();
    let base = fx.commit(None, &[], "base");
    let head = fx.commit(Some(base), &[], "head");
    let other = fx.commit(Some(base), &[], "other");
    fx.branch("main", base);
    fx.set_head("main");
    let value = serde_json::json!({"schema":1,"id":"K7M39QW2X4TB","facts":[
        {"k":"base","v":base.to_string()}, {"k":"edge","old":base.to_string(),"new":other.to_string(),"kind":"commit"}
    ]});
    let repo = fx.repo();
    let meta = repo
        .write_blob(&serde_json::to_vec(&value).unwrap())
        .unwrap()
        .detach();
    fx.set_ref("refs/stw/recovery/K7M39QW2X4TB/meta", meta);
    fx.set_ref("refs/stw/recovery/K7M39QW2X4TB/head", head);
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["complete"], true);
    assert_eq!(doc["diagnostics"][0]["code"], "schema-invalid");
}

#[test]
fn doctor_records_unknown_review_format_is_incomplete() {
    let fx = Fx::new();
    let root = fx.commit(
        None,
        &[],
        "Initialize review history\n\nStw-Review-Format: 2\n",
    );
    fx.set_ref("refs/stw/review/K7M39QW2X4TB/meta", root);
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["complete"], false);
    assert_eq!(doc["unchecked_count"], 1);
    assert_eq!(doc["diagnostics"][0]["code"], "unsupported");
}

#[test]
fn doctor_records_applies_the_message_schema() {
    let fx = Fx::new();
    let event = fx.commit(
        None,
        &[(
            "000001.json",
            Some("{\"from\":\"agent-a\",\"to\":\"agent-b\",\"text\":\"fixture message\"}\n"),
        )],
        "event",
    );
    fx.set_ref("refs/stw/data/messages/K7M39QW2X4TB", event);
    let output = doctor(&fx, true);
    assert!(output.status.success(), "{output:?}");
    let malformed = fx.commit(
        None,
        &[("000001.json", Some("{\"n\":1}\n"))],
        "ordinary incomplete message",
    );
    fx.set_ref("refs/stw/data/messages/K7M39QW2X4TB", malformed);
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(report(&output)["diagnostics"][0]["code"], "schema-invalid");
}

#[cfg(unix)]
#[test]
fn doctor_records_counts_distinct_non_utf8_ref_names() {
    use std::os::unix::ffi::OsStringExt as _;
    let fx = Fx::new();
    let commit = fx.commit(None, &[], "retained fixture");
    let dir = fx.path.join(".git/refs/stw/future");
    std::fs::create_dir_all(&dir).unwrap();
    for byte in [0x80, 0x81] {
        let name = std::ffi::OsString::from_vec(vec![b'r', byte]);
        std::fs::write(dir.join(name), format!("{commit}\n")).unwrap();
    }
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["complete"], false);
    assert_eq!(doc["refs_seen"], 2);
    assert_eq!(doc["unchecked_count"], 2);
    let rows = doc["diagnostics"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_ne!(rows[0]["ref"], rows[1]["ref"]);
}
