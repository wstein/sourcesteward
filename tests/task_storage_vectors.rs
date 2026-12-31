//! Test the V2 wire boundary without coupling the active CLI to it.
#[path = "../src/task_storage/mod.rs"]
mod storage;

use std::collections::BTreeMap;
use storage::{Actor, Document, Entry, Id, Oid, RevisionRef, WorkItemRef};
use stw::sha256;

fn unhex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn examples(raw: &str) -> BTreeMap<String, Vec<u8>> {
    serde_json::from_str::<BTreeMap<String, String>>(raw)
        .unwrap()
        .into_iter()
        .map(|(key, value)| (key, unhex(&value)))
        .collect()
}

fn valid() -> BTreeMap<String, Vec<u8>> {
    examples(include_str!("fixtures/task_storage/valid.json"))
}

fn object(name: &str) -> Entry {
    let v = valid();
    let Document::Known(entry) = Document::read(&v[name]).unwrap() else {
        panic!("{name}")
    };
    entry
}

#[test]
fn independent_bytes_round_trip_without_changing_their_meaning() {
    let v = valid();
    assert_eq!(v.len(), 18);
    for (name, data) in &v {
        let bytes = match name.as_str() {
            "wi-ref" => WorkItemRef::read(data).unwrap().bytes(),
            "revision-ref" => RevisionRef::read(data).unwrap().bytes(),
            "actor-name" | "actor-unknown" => Actor::read(data).unwrap().bytes(),
            "base" | "head" | "oid256" => Oid::read(data).unwrap().bytes(),
            _ => object(name).bytes().unwrap(),
        };
        assert_eq!(&bytes, data, "{name}");
    }
    assert_eq!(
        Actor::read(&v["actor-name"]).unwrap(),
        Actor::Declared("ana".into())
    );
    assert_eq!(Actor::read(&v["actor-unknown"]).unwrap(), Actor::Unknown);
    let Entry::Task(task) = object("task") else {
        panic!()
    };
    assert_eq!(task.lifecycle, storage::Lifecycle::Suspended);
    assert_eq!(task.items[0].scope, storage::Scope::Workspace(Id([5; 13])));
    assert_eq!(task.items[0].item, Id([6; 13]));
}

#[test]
fn malformed_bytes_and_invalid_bindings_are_refused() {
    // A later type/length check must not mask a duplicate carrying the same ID.
    let mut duplicate = valid()["repo"].clone();
    duplicate[0] += 1;
    duplicate.extend_from_slice(&valid()["repo"][7..]);
    assert!(matches!(
        Document::read(&duplicate),
        Err("duplicate or unordered map key")
    ));
    let cases = examples(include_str!("fixtures/task_storage/invalid.json"));
    assert_eq!(cases.len(), 14);
    for (name, raw) in cases {
        let rejected = match name.as_str() {
            "wi-wrong-scope-for-dayboard" => WorkItemRef::read(&raw)
                .unwrap()
                .dayboard(Id([5; 13]))
                .is_err(),
            "wi-text" | "wi-too-short" => WorkItemRef::read(&raw).is_err(),
            "digest-algorithm" => RevisionRef::read(&raw).is_err(),
            "short-oid" => Oid::read(&raw).is_err(),
            "digest-mismatch" => {
                let Document::Known(Entry::Occurrence(occ)) = Document::read(&raw).unwrap() else {
                    panic!()
                };
                occ.check_manifest(&valid()["manifest"]).is_err()
            }
            _ => Document::read(&raw).is_err(),
        };
        assert!(rejected, "accepted {name}");
    }
}

#[test]
fn a_repeat_save_is_a_new_occurrence_of_the_same_revision() {
    let v = valid();
    let Entry::Occurrence(first) = object("occurrence") else {
        panic!()
    };
    let Entry::Occurrence(second) = object("occurrence-repeat") else {
        panic!()
    };
    assert_ne!(first.id, second.id);
    assert_eq!(second.previous, Some(first.id));
    assert_eq!(first.revision, second.revision);
    for occ in [&first, &second] {
        occ.check_manifest(&v["manifest"]).unwrap();
        assert!(occ.check_manifest(&v["manifest-unknown"]).is_err());
    }
    let raw: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/task_storage/git.json")).unwrap();
    assert_eq!(stw::sha256::hex(&v["manifest"]), raw["manifest_sha256"]);
    let Entry::Manifest(manifest) = object("manifest") else {
        panic!()
    };
    assert_eq!(manifest.revision().unwrap(), first.revision);
    assert_eq!(manifest.records, [manifest.head]);
    assert!(manifest.dependencies.is_empty());
    assert_eq!(manifest.authorship, [Actor::Declared("ana".into())]);
    assert!(raw["head"]
        .as_str()
        .unwrap()
        .contains(&format!("parent {}\n", manifest.base.hex())));
}

#[test]
fn unknown_versions_remain_opaque_and_known_bytes_are_strict() {
    let bytes = valid()["repo"].clone();
    for offset in [2, 4, 6] {
        let mut future = bytes.clone();
        future[offset] = 22;
        assert_eq!(Document::read(&future).unwrap(), Document::Opaque(&future));
    }
    for end in 0..bytes.len() {
        assert!(
            Document::read(&bytes[..end]).is_err(),
            "prefix length {end}"
        );
    }
    let mut extra = bytes.clone();
    extra.push(0);
    assert!(Document::read(&extra).is_err());
    assert!(Document::read(&[0x9f, 0xff]).is_err());
    assert!(Document::read(&[0x81; 256]).is_err());
    assert!(Document::read(&[0x5b, 255, 255, 255, 255, 255, 255, 255, 255]).is_err());
}

#[test]
fn native_saves_need_declared_names_and_a_timestamp() {
    let Entry::Occurrence(mut row) = object("occurrence") else {
        panic!()
    };
    let mut tagged = valid()["manifest"].clone();
    assert_eq!(tagged.pop(), Some(1));
    tagged.push(2);
    assert!(Document::read(&tagged).is_err());
    row.provenance.kind = 2;
    assert!(Entry::Occurrence(row.clone()).bytes().is_err());
    row.provenance.kind = 1;
    row.saved_by = Some(Actor::Declared("  ".into()));
    assert!(Entry::Occurrence(row.clone()).bytes().is_err());
    row.saved_by = Some(Actor::Unknown);
    assert!(Entry::Occurrence(row.clone()).bytes().is_err());
    row.saved_by = Some(Actor::Declared("ana".into()));
    row.saved_at = None;
    assert!(Entry::Occurrence(row).bytes().is_err());
}

#[test]
fn sets_are_sorted_on_write_but_record_order_is_never_repaired() {
    let Entry::Task(mut task) = object("task") else {
        panic!()
    };
    let mut more = task.items[0].clone();
    more.item = Id([7; 13]);
    task.items.push(more.clone());
    let expected = Entry::Task(task.clone()).bytes().unwrap();
    task.items.reverse();
    assert_eq!(Entry::Task(task.clone()).bytes().unwrap(), expected);
    task.items.push(more);
    assert!(Entry::Task(task).bytes().is_err());
    let Entry::Manifest(mut m) = object("manifest") else {
        panic!()
    };
    let middle = Oid::Sha1([77; 20]);
    m.records.insert(0, middle);
    let links = [(middle, m.base), (m.head, middle)];
    let parents = |oid| links.iter().find(|(id, _)| *id == oid).map(|p| vec![p.1]);
    m.check_parents(parents).unwrap();
    assert!(m.check_parents(|_| None).is_err());
    assert!(m.check_parents(|_| Some(vec![])).is_err());
    let other = Oid::Sha1([78; 20]);
    for merge in [middle, m.head] {
        assert!(
            m.check_parents(|oid| {
                let mut list = parents(oid)?;
                if oid == merge {
                    list.push(other);
                }
                Some(list)
            })
            .is_err(),
            "accepted merge {merge:?}"
        );
    }
    m.records.reverse();
    assert!(m.check_parents(parents).is_err());
    m.records = vec![m.head];
    assert!(m.check_parents(parents).is_err());
    let entry = Entry::Manifest(m);
    let bytes = entry.bytes().unwrap();
    assert!(Document::read(&bytes).is_ok());
}

#[test]
fn both_sides_of_the_git_fixture_are_actual_commit_object_names() {
    let data: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/task_storage/git.json")).unwrap();
    for key in ["base", "head"] {
        let raw = data[key].as_str().unwrap().as_bytes();
        let oid =
            gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Commit, raw).unwrap();
        assert_eq!(oid.to_string(), Oid::read(&valid()[key]).unwrap().hex());
    }
}

#[test]
fn an_unknown_schema_keeps_unknown_values_verbatim() {
    let mut future = valid()["repo"].clone();
    future[0] = 0xa5;
    future[6] = 23;
    future.extend([9, 0xf5]);
    assert_eq!(Document::read(&future).unwrap(), Document::Opaque(&future));
    future[6] = 1;
    assert!(Document::read(&future).is_err());
}

#[test]
fn work_items_distinguish_repository_scope_from_dayboard_scope() {
    let v = valid();
    let mut repo = v["wi-ref"].clone();
    repo[2] = 1;
    let item = WorkItemRef::read(&repo).unwrap();
    assert_eq!(item.bytes(), repo);
    assert!(item.dayboard(Id([5; 13])).is_err());
    let board = WorkItemRef::read(&v["wi-ref"]).unwrap();
    assert_eq!(board.dayboard(Id([5; 13])).unwrap(), Id([6; 13]));
    assert!(board.dayboard(Id([1; 13])).is_err());
}

#[test]
fn payloads_have_one_unambiguous_spelling_in_closed_schemas() {
    let v = valid();
    let mut extra = v["repo"].clone();
    extra[0] += 1;
    extra.extend([8, 1]);
    assert!(Document::read(&extra).is_err());
    assert!(Actor::read(&unhex("a20002014d000102030405060708090a0b0c")).is_err());
    let mut malformed = v["actor-name"].clone();
    *malformed.last_mut().unwrap() = 255;
    assert!(Actor::read(&malformed).is_err());
    for bytes in [
        &[0xa1, 0, 0xf6][..],
        &[0xa1, 0, 0x7f, 0xff],
        &[0xa1, 0, 0xc0, 0x61, b'x'],
    ] {
        assert!(Actor::read(bytes).is_err());
    }
}

#[test]
fn lifecycle_codes_use_the_command_vocabulary() {
    use storage::Lifecycle::*;
    let Entry::Task(mut task) = object("task") else {
        panic!()
    };
    for (i, state) in [Planned, Active, Finished, Landed, Abandoned, Suspended]
        .into_iter()
        .enumerate()
    {
        task.lifecycle = state;
        let bytes = Entry::Task(task.clone()).bytes().unwrap();
        assert!(bytes.windows(2).any(|s| s == [5, (i + 1) as u8]));
        assert_eq!(
            Document::read(&bytes).unwrap(),
            Document::Known(Entry::Task(task.clone()))
        );
    }
}

#[test]
fn unsupported_types_are_preserved_without_registering_their_payloads() {
    for kind in [2, 18, 19] {
        let mut bytes = valid()["repo"].clone();
        bytes[4] = kind;
        assert_eq!(Document::read(&bytes).unwrap(), Document::Opaque(&bytes));
    }
}
