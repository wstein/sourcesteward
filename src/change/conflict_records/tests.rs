use super::*;
use crate::conflicts::{
    record::{encode_path, Block, Blocks, Kind, LabeledSide, Origin, OriginKind, PathRecord, Side},
    Merge,
};
use serde_json::Value;
use std::io::Write;

fn ok<T>(value: Result<T>) -> T {
    value.unwrap_or_else(|e| panic!("{}: {}", e.code, e.message))
}

struct Fixture {
    _dir: tempfile::TempDir,
    ctx: Ctx,
    base: ObjectId,
    source: ObjectId,
    side: ObjectId,
    other_side: ObjectId,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        gix::init(dir.path()).unwrap();
        // Fixture data only: set identity in the disposable repository rather
        // than writing any real repository or global configuration.
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(dir.path().join(".git/config"))
                .unwrap(),
            "\n[user]\nname = Fixture\nemail = fixture@example.test"
        )
        .unwrap();
        let ctx = ok(Ctx::open(dir.path()));
        let tree = ctx.repo.write_object(Tree::default()).unwrap().detach();
        let base = ok(commit(&ctx.repo, tree, vec![], "base\n"));
        let source = ok(commit(&ctx.repo, tree, vec![base], "source\n"));
        let side = ctx
            .repo
            .write_blob(b"unreachable side bytes\n")
            .unwrap()
            .detach();
        let other_side = ctx
            .repo
            .write_blob(b"other unreachable side\n")
            .unwrap()
            .detach();
        Self {
            _dir: dir,
            ctx,
            base,
            source,
            side,
            other_side,
        }
    }
    fn record(&self) -> Record {
        let term = |oid, label| LabeledSide {
            side: Some(Side {
                oid,
                mode: 0o100644,
            }),
            label: String::from(label),
        };
        let absent = LabeledSide {
            side: None,
            label: "missing".into(),
        };
        Record {
            schema: 1,
            change: "G000000000000".into(),
            commit: self.source,
            source: self.source,
            parent: self.base,
            origin: Origin {
                op: "operation".into(),
                onto: self.base,
                old_head: self.source,
                kind: OriginKind::Prepare,
                at: 1,
            },
            paths: vec![PathRecord {
                path: encode_path(b"dir/a\xff\t%"),
                kind: Kind::AddAdd,
                terms: Merge::new(vec![
                    term(self.side, "target"),
                    absent,
                    term(self.other_side, "source"),
                ])
                .unwrap(),
                blocks: None,
            }],
            state: State::Open,
            resolved_by: None,
            resolved_at: None,
            truncated: false,
            total_paths: 1,
        }
    }
}

#[test]
fn canonical_event_append_and_pin_reachability() {
    let fx = Fixture::new();
    let record = fx.record();
    let name = format!("{RECORDS}{}", record.change);
    let pins = format!("{PINS}{}", record.change);
    let updates = ok(stage(&fx.ctx, &[record.clone(), record.clone()]));
    assert!(ok(fx.ctx.reference(&name)).is_none());
    assert!(ok(fx.ctx.reference(&pins)).is_none());
    ok(fx.ctx.update_refs(&updates));
    let event = ok(fx.ctx.reference(&name)).unwrap();
    let tree = fx.ctx.repo.find_commit(event).unwrap().tree().unwrap();
    let entries: Vec<_> = tree.iter().map(|e| e.unwrap()).collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].filename(), "000001.json");
    assert_eq!(entries[1].filename(), "000002.json");
    let blob = fx.ctx.repo.find_blob(entries[0].id().detach()).unwrap();
    assert!(blob.data.starts_with(b"{\n  \"change\":"));
    assert!(blob.data.ends_with(b"\n"));
    let value: Value = serde_json::from_slice(&blob.data).unwrap();
    assert_eq!(value["paths"][0]["path"], "dir/a%FF%09%25");
    assert_eq!(
        serde_json::from_slice::<Record>(&blob.data).unwrap(),
        record
    );
    let pin = ok(fx.ctx.reference(&pins)).unwrap();
    let pin_commit = fx.ctx.repo.find_commit(pin).unwrap();
    assert!(pin_commit.parent_ids().any(|id| id.detach() == fx.source));
    let pin_tree = pin_commit.tree().unwrap();
    assert!(pin_tree
        .iter()
        .any(|entry| entry.unwrap().id().detach() == fx.side));
    let next = ok(stage(&fx.ctx, &[record]));
    ok(fx.ctx.update_refs(&next));
    let successor = ok(fx.ctx.reference(&name)).unwrap();
    assert_eq!(
        fx.ctx
            .repo
            .find_commit(successor)
            .unwrap()
            .parent_ids()
            .next()
            .unwrap()
            .detach(),
        event
    );
    let new_pin = ok(fx.ctx.reference(&pins)).unwrap();
    assert!(fx
        .ctx
        .repo
        .find_commit(new_pin)
        .unwrap()
        .parent_ids()
        .any(|id| id.detach() == pin));
}

#[test]
fn stale_head_and_stale_record_refuse_entire_transaction() {
    let fx = Fixture::new();
    let record = fx.record();
    let name = format!("{RECORDS}{}", record.change);
    let pins = format!("{PINS}{}", record.change);
    let head = "refs/stw/changes/G000000000000/head".to_owned();
    ok(fx.ctx.update_refs(&[(head.clone(), None, Some(fx.base))]));
    let mut stale = ok(stage(&fx.ctx, &[record.clone()]));
    stale.push((head.clone(), Some(fx.base), Some(fx.source)));
    ok(fx
        .ctx
        .update_refs(&[(head.clone(), Some(fx.base), Some(fx.source))]));
    assert!(fx.ctx.update_refs(&stale).is_err());
    assert!(ok(fx.ctx.reference(&name)).is_none());
    assert!(ok(fx.ctx.reference(&pins)).is_none());
    let first = ok(stage(&fx.ctx, &[record.clone()]));
    let mut competing = record;
    competing.origin.at += 1;
    let second = ok(stage(&fx.ctx, &[competing]));
    ok(fx.ctx.update_refs(&first));
    let record_id = ok(fx.ctx.reference(&name));
    let pin_id = ok(fx.ctx.reference(&pins));
    // A competing append from the same absent record lease cannot replace
    // the first event. Gitoxide permits idempotent creation of identical IDs;
    // this fixture deliberately creates a different event.
    assert!(fx.ctx.update_refs(&second).is_err());
    assert_eq!(ok(fx.ctx.reference(&name)), record_id);
    assert_eq!(ok(fx.ctx.reference(&pins)), pin_id);
}

#[test]
fn missing_blob_or_bad_state_refuses_but_gitlink_may_be_absent() {
    let fx = Fixture::new();
    let mut record = fx.record();
    let missing = ObjectId::from_hex(b"1111111111111111111111111111111111111111").unwrap();
    let term = |mode| LabeledSide {
        side: Some(Side { oid: missing, mode }),
        label: "side".into(),
    };
    let absent = LabeledSide {
        side: None,
        label: "missing".into(),
    };
    record.paths[0].terms =
        Merge::new(vec![term(0o100644), absent.clone(), term(0o100644)]).unwrap();
    assert!(stage(&fx.ctx, &[record.clone()]).is_err());
    record.paths[0].kind = Kind::SubmoduleConflict;
    record.paths[0].terms = Merge::new(vec![term(0o160000), absent, term(0o160000)]).unwrap();
    assert!(stage(&fx.ctx, &[record.clone()]).is_ok());
    record.state = State::Resolved;
    record.resolved_by = Some(fx.source);
    record.resolved_at = Some(2);
    assert!(stage(&fx.ctx, &[record]).is_err());
}

#[test]
fn serde_cardinality_and_path_validation() {
    let fx = Fixture::new();
    let record = fx.record();
    let mut value = serde_json::to_value(&record).unwrap();
    value["paths"][0]["terms"] = serde_json::json!([]);
    assert!(serde_json::from_value::<Record>(value).is_err());
    let mut bad = record.clone();
    bad.paths[0].path = "../escape".into();
    assert!(stage(&fx.ctx, &[bad]).is_err());
    let mut missing = record.clone();
    missing.total_paths = 2;
    assert!(stage(&fx.ctx, &[missing]).is_err());
    let mut truncated = record.clone();
    truncated.truncated = true;
    assert!(stage(&fx.ctx, &[truncated]).is_err());
    assert_eq!(
        decode_path(&record.paths[0].path),
        Some(b"dir/a\xff\t%".to_vec())
    );
    let labeled = record.paths[0].terms.terms()[0].clone();
    let mut renamed = labeled.clone();
    renamed.label = "other label".into();
    assert_ne!(labeled, renamed);
    let mut path = record.paths[0].clone();
    path.terms = Merge::new(vec![
        labeled,
        record.paths[0].terms.terms()[1].clone(),
        renamed,
    ])
    .unwrap();
    assert_eq!(path.formula().terms()[0], path.formula().terms()[2]);
}

#[test]
fn per_block_object_pins_and_mapping_validation() {
    let fx = Fixture::new();
    let mut record = fx.record();
    let gap = fx
        .ctx
        .repo
        .write_blob(b"independent gap content")
        .unwrap()
        .detach();
    let mut terms = record.paths[0].terms.terms().to_vec();
    terms[0].side = Some(Side {
        oid: gap,
        mode: 0o100644,
    });
    record.paths[0].blocks = Some(Blocks {
        total: 1,
        open: vec![0],
        marker_width: 7,
        terms: vec![Block {
            index: 0,
            terms: Merge::new(terms).unwrap(),
            source_indices: vec![0, 1, 2],
        }],
    });
    let updates = ok(stage(&fx.ctx, &[record.clone()]));
    ok(fx.ctx.update_refs(&updates));
    let pin = ok(fx.ctx.reference(&format!("{PINS}{}", record.change))).unwrap();
    let tree = fx.ctx.repo.find_commit(pin).unwrap().tree().unwrap();
    assert!(tree.iter().any(|entry| entry.unwrap().id().detach() == gap));
    let mut duplicate = record.clone();
    duplicate.paths[0].blocks.as_mut().unwrap().terms[0].source_indices = vec![0, 1, 0];
    assert!(stage(&fx.ctx, &[duplicate]).is_err());
    record.paths[0].blocks.as_mut().unwrap().terms[0].source_indices = vec![1, 0, 2];
    assert!(stage(&fx.ctx, &[record]).is_err());
}

#[test]
fn missing_old_pins_and_noncontiguous_event_tree_are_refused() {
    let fx = Fixture::new();
    let record = fx.record();
    let name = format!("{RECORDS}{}", record.change);
    let pins = format!("{PINS}{}", record.change);
    ok(fx.ctx.update_refs(&ok(stage(&fx.ctx, &[record.clone()]))));
    let prior = ok(fx.ctx.reference(&name)).unwrap();
    let pin = ok(fx.ctx.reference(&pins)).unwrap();
    ok(fx.ctx.update_refs(&[(pins.clone(), Some(pin), None)]));
    assert!(stage(&fx.ctx, &[record.clone()]).is_err());
    assert_eq!(ok(fx.ctx.reference(&name)), Some(prior));
    // Restore the pin in the fixture, then introduce an externally malformed
    // event tree. Appending must preserve rather than overwrite bad history.
    ok(fx.ctx.update_refs(&[(pins, None, Some(pin))]));
    let blob = fx
        .ctx
        .repo
        .write_blob(canonical(&record).unwrap_or_else(|e| panic!("{}", e.message)))
        .unwrap()
        .detach();
    let tree = fx
        .ctx
        .repo
        .write_object(&Tree {
            entries: vec![Entry {
                mode: EntryKind::Blob.into(),
                filename: "000002.json".into(),
                oid: blob,
            }],
        })
        .unwrap()
        .detach();
    let bad = ok(commit(&fx.ctx.repo, tree, vec![prior], "bad sequence\n"));
    ok(fx
        .ctx
        .update_refs(&[(name.clone(), Some(prior), Some(bad))]));
    assert!(stage(&fx.ctx, &[record]).is_err());
    assert_eq!(ok(fx.ctx.reference(&name)), Some(bad));
}

#[test]
fn a_noncanonical_prior_event_is_refused_without_replacing_it() {
    let fx = Fixture::new();
    let record = fx.record();
    let name = format!("{RECORDS}{}", record.change);
    ok(fx.ctx.update_refs(&ok(stage(&fx.ctx, &[record.clone()]))));
    let prior = ok(fx.ctx.reference(&name)).unwrap();
    let bytes = serde_json::to_vec_pretty(&record).unwrap();
    assert_ne!(bytes, ok(canonical(&record)));
    let blob = fx.ctx.repo.write_blob(bytes).unwrap().detach();
    let tree = fx
        .ctx
        .repo
        .write_object(&Tree {
            entries: vec![Entry {
                mode: EntryKind::Blob.into(),
                filename: "000001.json".into(),
                oid: blob,
            }],
        })
        .unwrap()
        .detach();
    let bad = ok(commit(
        &fx.ctx.repo,
        tree,
        vec![prior],
        "noncanonical event\n",
    ));
    ok(fx
        .ctx
        .update_refs(&[(name.clone(), Some(prior), Some(bad))]));
    let before = ok(fx.ctx.reference(&name));
    let refusal = stage(&fx.ctx, &[record]).unwrap_err();
    assert!(refusal
        .message
        .contains("noncanonical prior conflict event"));
    assert_eq!(ok(fx.ctx.reference(&name)), before);
}
