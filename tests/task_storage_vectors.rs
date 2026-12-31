//! Test the V2 wire boundary without coupling the active CLI to it.
#[path = "../src/task_storage/mod.rs"]
mod storage;

use std::collections::BTreeMap;
use storage::{Document, Entry, Id, Oid, WorkItemRef};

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
    assert_eq!(v.len(), 8);
    for (name, data) in &v {
        let bytes = match name.as_str() {
            "wi-ref" => WorkItemRef::read(data).unwrap().bytes(),
            "base" | "head" | "oid256" => Oid::read(data).unwrap().bytes(),
            _ => object(name).bytes().unwrap(),
        };
        assert_eq!(&bytes, data, "{name}");
    }
    let Entry::Task(task) = object("task") else {
        panic!()
    };
    assert_eq!(task.lifecycle, storage::Lifecycle::Open);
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
    assert_eq!(cases.len(), 8);
    for (name, raw) in cases {
        let rejected = match name.as_str() {
            "wi-wrong-scope-for-dayboard" => WorkItemRef::read(&raw)
                .unwrap()
                .dayboard(Id([5; 13]))
                .is_err(),
            "wi-text" | "wi-too-short" => WorkItemRef::read(&raw).is_err(),
            "short-oid" => Oid::read(&raw).is_err(),
            _ => Document::read(&raw).is_err(),
        };
        assert!(rejected, "accepted {name}");
    }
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
    for bytes in [
        &[0xa1, 0, 0xf6][..],
        &[0xa1, 0, 0x7f, 0xff],
        &[0xa1, 0, 0xc0, 0x61, b'x'],
    ] {
        assert!(WorkItemRef::read(bytes).is_err());
    }
}

#[test]
fn lifecycle_codes_use_the_command_vocabulary() {
    use storage::Lifecycle::*;
    let Entry::Task(mut task) = object("task") else {
        panic!()
    };
    for code in [2, 6] {
        let mut bytes = valid()["task"].clone();
        let field = bytes.windows(3).position(|w| w == [5, 1, 6]).unwrap();
        bytes[field + 1] = code;
        assert!(Document::read(&bytes).is_err());
    }
    for (code, state) in [(1, Open), (3, Finished), (4, Landed), (5, Abandoned)] {
        task.lifecycle = state;
        let bytes = Entry::Task(task.clone()).bytes().unwrap();
        assert!(bytes.windows(2).any(|s| s == [5, code]));
        assert_eq!(
            Document::read(&bytes).unwrap(),
            Document::Known(Entry::Task(task.clone()))
        );
    }
}

#[test]
fn unsupported_types_are_preserved_without_registering_their_payloads() {
    for kind in [2, 6, 7, 18, 19] {
        let mut bytes = valid()["repo"].clone();
        bytes[4] = kind;
        assert_eq!(Document::read(&bytes).unwrap(), Document::Opaque(&bytes));
    }
}

#[test]
fn optional_extensions_are_readable_but_never_rewritten() {
    let mut repo = valid()["repo"].clone();
    repo[0] += 1;
    repo.extend([0x18, 128, 0x82, 1, 2]);
    let document = Document::read(&repo).unwrap();
    assert_eq!(document.entry().unwrap(), &object("repo"));
    assert_eq!(document.original(), Some(repo.as_slice()));
    assert!(document.write().is_err());
    assert_eq!(
        Document::Known(object("repo")).write().unwrap(),
        valid()["repo"]
    );
    let key = repo.len() - 4;
    repo[key] = 127;
    assert!(Document::read(&repo).is_err());
    repo.pop();
    assert!(Document::read(&repo).is_err());
}

#[test]
fn extension_values_follow_the_profile_and_known_fields_stay_checked() {
    let mut raw = valid()["repo"].clone();
    raw[0] += 1;
    raw.extend([0x18, 128, 0xf5]);
    let doc = Document::read(&raw).unwrap();
    assert_eq!(doc.entry().unwrap(), &object("repo"));
    assert_eq!(doc.original(), Some(raw.as_slice()));
    let end = raw.len() - 1;
    raw[end] = 0xf6;
    assert!(Document::read(&raw).is_err());
    raw[end] = 0xf4;
    raw[7] = 8;
    assert!(Document::read(&raw).is_err());
}
