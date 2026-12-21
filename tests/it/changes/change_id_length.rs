//! Change ids have 12 to 64 characters and are read as they are written (D-30): no alias, no migration.
use std::fs;

use serde_json::json;

use super::change::{fixture, git, json, start};
use crate::common::Fx;

const TWELVE: &str = "K7M39QW2X4TB";
const THIRTEEN: &str = "K7M39QW2X4TB0";

fn long() -> String {
    format!("P{}", "7".repeat(63))
}

/// An open record with the refs and the id inside as the given id.
fn record(fx: &Fx, id: &str) {
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let meta = json!({"schema": 1, "id": id, "facts": [
        {"k": "name", "at": 1, "v": "by id"},
        {"k": "status", "at": 1, "v": "open"},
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
                &format!("refs/stw/changes/{id}/{leaf}"),
                value,
            ],
        );
    }
}

fn ids(fx: &Fx) -> Vec<String> {
    let doc = json(&fx.path, &["--all"], 0);
    let mut out: Vec<String> = doc["changes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap().to_string())
        .collect();
    out.sort();
    out
}

#[test]
fn a_12_character_id_stays_12_and_a_13_character_id_is_its_own() {
    let fx = fixture();
    record(&fx, TWELVE);
    assert_eq!(ids(&fx), [TWELVE]);
    let doc = json(&fx.path, &["show", TWELVE], 0);
    assert_eq!(doc["change"]["id"], TWELVE, "{doc}");
    record(&fx, THIRTEEN);
    record(&fx, &long());
    let mut expected = vec![TWELVE.to_string(), THIRTEEN.to_string(), long()];
    expected.sort();
    assert_eq!(ids(&fx), expected);
    for id in [THIRTEEN.to_string(), long()] {
        let doc = json(&fx.path, &["show", &id], 0);
        assert_eq!(doc["change"]["id"], id.as_str(), "{doc}");
    }
}

#[test]
fn ids_under_12_and_over_64_characters_are_no_ids() {
    let fx = fixture();
    record(&fx, "K7M39QW2X4T");
    record(&fx, &format!("{}7", long()));
    assert!(ids(&fx).is_empty());
    for typed in [format!("{}7", long()), format!("{}77", long())] {
        let doc = json(&fx.path, &["show", &typed], 2);
        assert_eq!(doc["error"]["code"], "bad-id", "{doc}");
    }
    let doc = json(&fx.path, &["show", "K7M39QW2X4T"], 1);
    assert_eq!(doc["error"]["code"], "not-found", "{doc}");
}

#[test]
fn an_exact_id_goes_before_the_prefix_of_a_longer_id() {
    let fx = fixture();
    record(&fx, TWELVE);
    record(&fx, THIRTEEN);
    let doc = json(&fx.path, &["show", TWELVE], 0);
    assert_eq!(doc["change"]["id"], TWELVE, "{doc}");
    let doc = json(&fx.path, &["show", THIRTEEN], 0);
    assert_eq!(doc["change"]["id"], THIRTEEN, "{doc}");
    // a prefix that is no id of its own still must be unique
    let doc = json(&fx.path, &["show", "k7m39qw2x4t"], 1);
    assert_eq!(doc["error"]["code"], "ambiguous-id", "{doc}");
    record(&fx, "P2WQ8F1C0D9E0");
    let doc = json(&fx.path, &["show", "p2wq"], 0);
    assert_eq!(doc["change"]["id"], "P2WQ8F1C0D9E0", "{doc}");
}

#[test]
fn the_review_store_does_not_call_a_13_character_ref_legacy() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let status = |exit: i32| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env_remove("STW_MODEL")
            .args(["review", "status", &id, "--as", "reviewer", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(exit), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    status(0);
    for name in [THIRTEEN.to_string(), long()] {
        git(
            &fx.path,
            &["update-ref", &format!("refs/stw/review/{name}/meta"), &head],
        );
        let out = status(0);
        assert!(!out.contains("legacy-review-store"), "{name}: {out}");
        git(
            &fx.path,
            &["update-ref", "-d", &format!("refs/stw/review/{name}/meta")],
        );
    }
    git(
        &fx.path,
        &["update-ref", "refs/stw/review/K7M39QW2X4T/meta", &head],
    );
    assert!(status(3).contains("legacy-review-store"));
}
