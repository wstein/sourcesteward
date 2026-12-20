//! Records that an older version wrote under a 12-character id (D-20261220-12): read as the id plus `0`, never written.
use std::fs;

use serde_json::json;

use super::change::{fixture, git, json};
use crate::common::Fx;

const OPEN: &str = "K7M39QW2X4TB";
const CLOSED: &str = "P2WQ8F1C0D9E";

/// A record as the old layout wrote it: refs under the 12-character id and that id inside the record.
fn old_record(fx: &Fx, namespace: &str, id: &str, status: &str) {
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let meta = json!({"schema": 1, "id": id, "facts": [
        {"k": "name", "at": 1, "v": "from an old version"},
        {"k": "status", "at": 1, "v": status},
        {"k": "base", "at": 1, "v": head, "why": "start", "rev": "HEAD"},
    ]});
    let file = fx.path.join(".git/record.json");
    fs::write(&file, meta.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    for (leaf, value) in [("head", &head), ("meta", &blob)] {
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/{namespace}/{id}/{leaf}"),
                value,
            ],
        );
    }
}

fn refs(fx: &Fx) -> String {
    git(
        &fx.path,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/stw/",
        ],
    )
}

#[test]
fn a_record_under_a_12_character_ref_is_read_as_the_id_plus_a_zero() {
    let fx = fixture();
    old_record(&fx, "changes", OPEN, "open");
    old_record(&fx, "recovery", CLOSED, "abandoned");
    let doc = json(&fx.path, &["--all"], 0);
    let ids: Vec<&str> = doc["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["K7M39QW2X4TB0", "P2WQ8F1C0D9E0"], "{doc}");
    for typed in [OPEN, "K7M39QW2X4TB0", "k7m3"] {
        let doc = json(&fx.path, &["show", typed], 0);
        assert_eq!(doc["change"]["id"], "K7M39QW2X4TB0", "{typed}: {doc}");
        assert_eq!(doc["change"]["name"], "from an old version");
    }
    let doc = json(&fx.path, &["show", CLOSED], 0);
    assert_eq!(doc["change"]["id"], "P2WQ8F1C0D9E0", "{doc}");
    assert_eq!(doc["change"]["status"], "abandoned");
}

#[test]
fn a_record_under_a_12_character_ref_is_never_written() {
    let fx = fixture();
    old_record(&fx, "changes", OPEN, "open");
    old_record(&fx, "recovery", CLOSED, "abandoned");
    let before = refs(&fx);
    for args in [["abandon", OPEN], ["reopen", CLOSED]] {
        let doc = json(&fx.path, &args, 1);
        assert_eq!(doc["error"]["code"], "legacy-id", "{args:?}: {doc}");
        assert_eq!(refs(&fx), before, "{args:?}");
    }
}
