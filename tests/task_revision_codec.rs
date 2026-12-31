use stw::task_storage::{
    Actor, Document, Entry, Id, Manifest, Occurrence, Oid, Origin, Provenance,
};

fn manifest() -> Manifest {
    Manifest {
        repository: Id([1; 13]),
        task: Id([2; 13]),
        base: Oid::Sha1([3; 20]),
        head: Oid::Sha1([4; 20]),
        records: vec![Oid::Sha1([4; 20])],
        dependencies: vec![],
        target: Id([5; 13]),
        authorship: vec![],
        origin: Origin::Native,
    }
}

#[test]
fn saved_provenance_does_not_change_revision_identity() {
    let manifest = manifest();
    let revision = manifest.revision().unwrap();
    let first = Occurrence {
        id: Id([6; 13]),
        task: manifest.task,
        revision: revision.clone(),
        previous: None,
        provenance: Provenance {
            kind: 1,
            evidence: Id([7; 13]),
        },
        saved_at: Some(11),
        saved_by: Some(Actor::Declared("alice".into())),
    };
    let mut second = first.clone();
    second.id = Id([8; 13]);
    second.previous = Some(first.id);
    second.saved_at = Some(12);
    second.saved_by = Some(Actor::Declared("bob".into()));
    assert_ne!(
        Entry::Occurrence(first.clone()).bytes().unwrap(),
        Entry::Occurrence(second.clone()).bytes().unwrap()
    );
    assert_eq!(first.revision, second.revision);
    first
        .check_manifest(&Entry::Manifest(manifest.clone()).bytes().unwrap())
        .unwrap();
    second
        .check_manifest(&Entry::Manifest(manifest).bytes().unwrap())
        .unwrap();
    let raw = Entry::Occurrence(second.clone()).bytes().unwrap();
    assert_eq!(
        Document::read(&raw).unwrap().entry().unwrap(),
        &Entry::Occurrence(second)
    );
}

#[test]
fn a_manifest_with_unknown_optional_fields_remains_readable() {
    let manifest = manifest();
    let mut raw = Entry::Manifest(manifest.clone()).bytes().unwrap();
    raw[0] += 1;
    raw.extend([0x18, 128, 1]);
    let doc = Document::read(&raw).unwrap();
    assert_eq!(doc.original(), Some(raw.as_slice()));
    assert!(doc.write().is_err());
    let occurrence = Occurrence {
        id: Id([6; 13]),
        task: manifest.task,
        revision: stw::task_storage::RevisionRef {
            task: manifest.task,
            digest: stw::sha256::digest(&raw),
        },
        previous: None,
        provenance: Provenance {
            kind: 1,
            evidence: Id([7; 13]),
        },
        saved_at: Some(11),
        saved_by: Some(Actor::Declared("alice".into())),
    };
    occurrence.check_manifest(&raw).unwrap();
}

#[test]
fn revision_objects_match_independent_reference_bytes() {
    let fixtures: std::collections::BTreeMap<String, String> =
        serde_json::from_str(include_str!("fixtures/task_storage/revision.json")).unwrap();
    for (name, hex) in fixtures {
        let bytes = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect::<Vec<_>>();
        let document = Document::read(&bytes).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(document.write().unwrap(), bytes, "{name}");
    }
}
