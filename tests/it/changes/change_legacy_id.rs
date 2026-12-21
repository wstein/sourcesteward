//! Records that an older version wrote under a 12-character id (D-20261220-12): read as the id plus `0`, never written.
use std::fs;

use serde_json::json;

use super::change::{fixture, git, json, real, start};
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

#[test]
fn purge_keeps_the_trash_folder_of_an_open_change_with_an_old_id() {
    let fx = fixture();
    old_record(&fx, "changes", OPEN, "open");
    let folder = real(&fx.path).join(format!(".worktrees/.trash/{OPEN}-20200101T000000Z"));
    fs::create_dir_all(&folder).unwrap();
    let doc = json(&fx.path, &["purge"], 0);
    let entry = doc["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"].as_str().is_some_and(|n| n.starts_with(OPEN)))
        .unwrap_or_else(|| panic!("no entry: {doc}"));
    assert_eq!(entry["decision"], "keep", "{doc}");
    assert_eq!(entry["reason"], "change-open", "{doc}");
    assert_eq!(doc["delete_count"], 0, "{doc}");
}

fn claim(dir: &std::path::Path, args: &[&str]) -> serde_json::Value {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .env_remove("STW_AGENT")
        .env_remove("STW_MODEL")
        .args(["claim", "--json"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn a_claim_under_a_12_character_ref_is_read_as_the_id_plus_a_zero() {
    let fx = fixture();
    let (id, worktree) = start(&fx.path);
    claim(&worktree, &["--as", "holder"]);
    let new_ref = format!("refs/stw/claim/changes/{id}");
    let old = &id[..12];
    let record = git(&fx.path, &["cat-file", "blob", &new_ref]).replace(&id, old);
    let file = fx.path.join(".git/claim-old.json");
    fs::write(&file, record).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", "-d", &new_ref]);
    git(&fx.path, &["update-ref", &format!("refs/stw/claim/changes/{old}"), &blob]);
    // the list names the claim by the 13-character id and does not fail for the whole repository
    let list = claim(&fx.path, &["--list"]);
    assert_eq!(list["claims"][0]["subject"], format!("change:{id}"), "{list}");
    assert_eq!(list["claims"][0]["agent"], "holder", "{list}");
    // a check by the 13-character id finds the holder
    let held = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env_remove("STW_AGENT")
        .env_remove("STW_MODEL")
        .args(["claim", "--json", "--as", "other", "--check", &id])
        .output()
        .unwrap();
    assert_eq!(held.status.code(), Some(1), "{held:?}");
    let doc: serde_json::Value = serde_json::from_slice(&held.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "claimed-by-other", "{doc}");
}
