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
fn doctor_records_rejects_an_incomplete_packed_inventory() {
    let fx = Fx::new();
    let commit = fx.commit(None, &[], "head");
    let path = fx.path.join(".git/packed-refs");
    // A sorted packed file can hide bad rows outside the prefix lookup.
    let mut good = "# pack-refs with: sorted\n".to_owned();
    for number in 0..120 {
        good.push_str(&format!("{commit} refs/heads/{number:05}\n"));
    }
    good.push_str(&format!("{commit} refs/stw/backup/1/1\n"));
    std::fs::write(&path, &good).unwrap();
    let output = doctor(&fx, true);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(report(&output)["refs_checked"], 1);

    // Keep an otherwise healthy ref to prove the scan still examines known entries.
    let first_ref = good.find('\n').unwrap() + 1;
    good.insert_str(first_ref, "malformed packed ref\n");
    std::fs::write(&path, good).unwrap();
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let doc = report(&output);
    assert_eq!(doc["complete"], false);
    assert_eq!(doc["incomplete_reason"], "inventory");
    assert_eq!(doc["refs_checked"], 1);
    assert_eq!(
        doc["diagnostics"][0],
        serde_json::json!({"ref": null, "code": "unreadable", "lost_kind": "record inventory"})
    );
}

#[test]
fn doctor_records_accepts_a_loose_override_of_a_packed_backup() {
    let fx = Fx::new();
    let packed = fx.commit(None, &[], "packed");
    let loose = fx.commit(None, &[], "loose");
    let name = "refs/stw/backup/1/1";
    std::fs::write(
        fx.path.join(".git/packed-refs"),
        format!("{packed} {name}\n"),
    )
    .unwrap();
    fx.set_ref(name, loose);
    let output = doctor(&fx, true);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(report(&output)["refs_checked"], 1);
}

#[test]
fn doctor_records_accepts_backup_blobs_and_resolve_commits() {
    let fx = Fx::new();
    let commit = fx.commit(None, &[], "resolve backup");
    let blob = fx.repo().write_blob(b"previous record").unwrap().detach();
    fx.set_ref("refs/stw/backup/1/1", blob);
    fx.set_ref("refs/stw/resolve-backup/K7M39QW2X4TB/1", commit);
    let output = doctor(&fx, true);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(report(&output)["refs_checked"], 2);
    fx.set_ref("refs/stw/resolve-backup/K7M39QW2X4TB/2", blob);
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["complete"], true);
    assert_eq!(doc["diagnostics"][0]["code"], "schema-invalid");
}

#[test]
fn doctor_records_marks_symbolic_partner_unreadable() {
    let fx = Fx::new();
    let commit = fx.commit(None, &[], "head");
    let id = "K7M39QW2X4TB";
    let meta_name = format!("refs/stw/changes/{id}/meta");
    let head_name = format!("refs/stw/changes/{id}/head");
    fx.set_ref(&head_name, commit);
    std::fs::write(
        fx.path.join(".git").join(&meta_name),
        b"ref: refs/heads/main\n",
    )
    .unwrap();
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    let rows = doc["diagnostics"].as_array().unwrap();
    assert!(rows
        .iter()
        .any(|d| d["ref"] == meta_name && d["code"] == "unreadable"));
    assert!(rows
        .iter()
        .any(|d| d["ref"] == head_name && d["code"] == "unreadable"));
    assert_eq!(doc["complete"], true);

    // Gix omits a malformed loose ref from the iterator and surfaces an inventory error.
    std::fs::write(
        fx.path.join(".git").join(&meta_name),
        b"malformed loose ref\n",
    )
    .unwrap();
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["incomplete_reason"], "inventory");
    assert!(doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| { d["ref"] == head_name && d["code"] == "unreadable" }));
}

#[test]
fn doctor_records_checks_the_body_of_a_required_base() {
    use std::io::Write as _;
    let fx = Fx::new();
    let base = fx.commit(None, &[], "base");
    let head = fx.commit(Some(base), &[], "head");
    let id = "K7M39QW2X4TB";
    let name = format!("refs/stw/changes/{id}/meta");
    let value = serde_json::json!({"schema":1,"id":id,"facts":[{"k":"base","v":base.to_string()}]});
    let object = fx.repo().write_blob(value.to_string()).unwrap().detach();
    fx.set_ref(&name, object);
    fx.set_ref(&format!("refs/stw/changes/{id}/head"), head);
    assert!(doctor(&fx, true).status.success());

    // The local fixture's loose base retains a readable header but has no body.
    let oid = base.to_string();
    let path = fx.path.join(".git/objects").join(&oid[..2]).join(&oid[2..]);
    std::fs::remove_file(&path).unwrap();
    let mut compressed = gix::zlib::stream::deflate::Write::new(
        std::fs::File::create(path).unwrap(),
        gix::zlib::Compression::default(),
    );
    compressed.write_all(b"commit 100\0").unwrap();
    compressed.flush().unwrap();
    assert!(fx.repo().try_find_header(base).unwrap().is_some());
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert!(doc["diagnostics"].as_array().unwrap().iter().any(|d| {
        d["ref"] == name && (d["code"] == "unreadable" || d["code"] == "schema-invalid")
    }));
}

#[test]
fn doctor_records_separates_event_size_from_truncation() {
    let fx = Fx::new();
    let event = serde_json::json!({"value": "a".repeat(1 << 19)}).to_string();
    let commit = fx.commit(
        None,
        &[("000001.json", Some(&event)), ("000002.json", Some(&event))],
        "events over the cumulative limit",
    );
    fx.set_ref("refs/stw/data/backlog/item", commit);
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["complete"], false);
    assert_eq!(doc["incomplete_reason"], "record-size");
    assert_eq!(doc["unchecked_count"], 1);
    assert_eq!(doc["diagnostics"][0]["code"], "record-too-large");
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
            Some(
                "{\"from\":\"agent-a\",\"to\":\"agent-b\",\"text\":\"fixture message\",\"at\":1}\n",
            ),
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

/// Two unsupported names, each reported once and kept apart.
fn assert_two_distinct_unsupported_refs(fx: &Fx) {
    let listed = Command::new("git")
        .fixture_env_clear()
        .current_dir(&fx.path)
        .args(["for-each-ref", "--format=%(refname)", "refs/stw/future"])
        .output()
        .unwrap();
    assert!(listed.status.success(), "{listed:?}");
    assert_eq!(
        listed.stdout,
        b"refs/stw/future/r\x80\nrefs/stw/future/r\x81\n"
    );
    let output = doctor(fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["complete"], false);
    assert_eq!(doc["refs_seen"], 2);
    assert_eq!(doc["unchecked_count"], 2);
    let rows = doc["diagnostics"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_ne!(rows[0]["ref"], rows[1]["ref"]);
}

// packed-refs holds the raw bytes on every file system; APFS refuses such file names.
#[cfg(unix)]
#[test]
fn doctor_records_counts_distinct_non_utf8_ref_names() {
    let fx = Fx::new();
    let commit = fx.commit(None, &[], "retained fixture");
    let mut packed = b"# pack-refs with: sorted\n".to_vec();
    for byte in [0x80, 0x81] {
        packed.extend_from_slice(format!("{commit} refs/stw/future/r").as_bytes());
        packed.extend_from_slice(&[byte, b'\n']);
    }
    std::fs::write(fx.path.join(".git/packed-refs"), packed).unwrap();
    assert_two_distinct_unsupported_refs(&fx);
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_records_counts_distinct_non_utf8_loose_ref_names() {
    use std::os::unix::ffi::OsStringExt as _;
    let fx = Fx::new();
    let commit = fx.commit(None, &[], "retained fixture");
    let dir = fx.path.join(".git/refs/stw/future");
    std::fs::create_dir_all(&dir).unwrap();
    for byte in [0x80, 0x81] {
        let name = std::ffi::OsString::from_vec(vec![b'r', byte]);
        std::fs::write(dir.join(name), format!("{commit}\n")).unwrap();
    }
    assert_two_distinct_unsupported_refs(&fx);
}

#[test]
fn doctor_records_reads_checkpoint_restack_and_conflict_pins() {
    use crate::changes::change::{commit, fixture, git, json as change, start};
    use gix::ObjectId;
    use stw::conflicts::{
        record::{Kind, LabeledSide, Origin, OriginKind, PathRecord, Record, Side, State},
        Merge,
    };
    let fx = fixture();
    let base = ObjectId::from_hex(git(&fx.path, &["rev-parse", "HEAD"]).as_bytes()).unwrap();
    let (id, worktree) = start(&fx.path);
    let head =
        ObjectId::from_hex(commit(&worktree, "fixture", "work\n", "work").as_bytes()).unwrap();
    change(&worktree, &["save", &id], 0);
    let repo = fx.repo();
    let side = |text: &[u8]| LabeledSide {
        side: Some(Side {
            oid: repo.write_blob(text).unwrap().detach(),
            mode: 0o100644,
        }),
        label: "fixture".into(),
    };
    let record = Record {
        schema: 1,
        change: id,
        commit: head,
        source: base,
        parent: base,
        origin: Origin {
            op: "fixture".into(),
            onto: base,
            old_head: base,
            kind: OriginKind::Rebase,
            at: 1,
        },
        paths: vec![PathRecord {
            path: "fixture".into(),
            kind: Kind::Text,
            terms: Merge::new(vec![side(b"ours"), side(b"base"), side(b"theirs")]).unwrap(),
            blocks: None,
        }],
        state: State::Open,
        resolved_by: None,
        resolved_at: None,
        truncated: false,
        total_paths: 1,
    };
    stw::record_conflict(&fx.path, &record).unwrap();
    // Ordinary checkpoint and prepared-restack records in their existing formats.
    let index = fx.commit(Some(base), &[], "index");
    let checkpoint = serde_json::json!({"format":"stw-workspace-v1", "base":base.to_string(), "index":index.to_string(), "included":[], "omitted":[]});
    let task = fx.commit(Some(index), &[], &checkpoint.to_string());
    fx.set_ref("refs/stw/tasks/fixture", task);
    let plan = serde_json::json!({"branch":"refs/heads/topic", "onto":"refs/heads/main", "old":base.to_string(), "onto_oid":base.to_string(), "new":head.to_string(), "oldbase":base.to_string(), "pairs":[]});
    let prepared = fx.commit_with_parents(
        vec![base, head],
        None,
        &[("plan.json", Some(&plan.to_string()))],
        "restack fixture",
    );
    fx.set_ref(
        "refs/stw/restack-prepared/0123456789abcdef0123456789abcdef",
        prepared,
    );
    fx.set_ref("refs/stw/recovery/sync/20261224T000000Z-abcd1234/1", base);
    let counter = repo.write_blob(b"1 1-1").unwrap().detach();
    fx.set_ref("refs/stw/backup-counter", counter);
    // A generic operation hold can retain a record blob, not only a commit.
    fx.set_ref("refs/stw/op/undo-20261224T000000Z-abcd/1", counter);
    let output = doctor(&fx, true);
    assert!(output.status.success(), "{output:?}");
    let doc = report(&output);
    assert_eq!(doc["complete"], true);
    assert!(doc["refs_checked"].as_u64().unwrap() >= 9);

    let pins = doc["refs_seen"].as_u64().unwrap();
    let dir = fx.path.join(".git/refs/stw/data/conflict-pins");
    let pin = std::fs::read_dir(dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::remove_file(pin).unwrap();
    let output = doctor(&fx, true);
    assert_eq!(output.status.code(), Some(1));
    let doc = report(&output);
    assert_eq!(doc["complete"], true);
    assert_eq!(doc["refs_seen"], pins - 1);
    assert!(doc["diagnostics"].as_array().unwrap().iter().any(|row| {
        row["code"] == "dangling"
            && row["ref"]
                .as_str()
                .unwrap()
                .starts_with("refs/stw/data/conflicts/")
    }));
}
