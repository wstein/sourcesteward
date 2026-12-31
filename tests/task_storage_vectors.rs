//! Test the V2 wire boundary without coupling the active CLI to it.
#[path = "../src/task_storage/mod.rs"]
mod storage;

use std::collections::BTreeMap;
use storage::{Actor, Document, Entry, Id, Oid, RevisionRef, WorkItemRef};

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
    for (name, data) in &v {
        let bytes = match name.as_str() {
            "wi-ref" => WorkItemRef::read(data).unwrap().bytes(),
            "revision-ref" => RevisionRef::read(data).unwrap().bytes(),
            "actor-name" | "actor-unknown" => Actor::read(data).unwrap().bytes(),
            "actor-id-later" => {
                assert!(Actor::read(data).is_err());
                continue;
            }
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
    assert_eq!(task.items[0].workspace, Id([5; 13]));
    assert_eq!(task.items[0].item, Id([6; 13]));
}

#[test]
fn malformed_bytes_and_invalid_bindings_are_refused() {
    let cases = examples(include_str!("fixtures/task_storage/invalid.json"));
    assert_eq!(cases.len(), 19);
    for (name, raw) in cases {
        let rejected = match name.as_str() {
            "wi-text" | "wi-too-short" | "wi-wrong-scope-for-dayboard" => {
                WorkItemRef::read(&raw).is_err()
            }
            "digest-algorithm" => RevisionRef::read(&raw).is_err(),
            "short-oid" => Oid::read(&raw).is_err(),
            "number-collision" => {
                let Entry::Number(old) = object("number") else {
                    panic!()
                };
                let Document::Known(Entry::Number(other)) = Document::read(&raw).unwrap() else {
                    panic!()
                };
                old.check_replay(&other).is_err()
            }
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
        assert!(occ.check_manifest(&v["manifest-import"]).is_err());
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
    let Entry::Number(binding) = object("number") else {
        panic!()
    };
    binding.check_replay(&binding).unwrap();
    assert_eq!(binding.occurrence, first.id);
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
