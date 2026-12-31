//! Change ids have 12 to 64 characters and are read as they are written (D-30): no alias, no migration.
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

use super::change::{fixture, git, json, start, stw};
use super::change_close::{put, repo};
use crate::common::Fx;

const TWELVE: &str = "K7M39QW2X4TB";
const THIRTEEN: &str = "K7M39QW2X4TB0";

fn long() -> String {
    format!("P{}", "7".repeat(63))
}

/// An open record with the refs and the id inside as the given id.
pub(crate) fn record(fx: &Fx, id: &str) {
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
    let mut out: Vec<String> = doc["data"]["items"]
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
    assert_eq!(doc["data"]["change"]["id"], TWELVE, "{doc}");
    record(&fx, THIRTEEN);
    record(&fx, &long());
    let mut expected = vec![TWELVE.to_string(), THIRTEEN.to_string(), long()];
    expected.sort();
    assert_eq!(ids(&fx), expected);
    for id in [THIRTEEN.to_string(), long()] {
        let doc = json(&fx.path, &["show", &id], 0);
        assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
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
    let doc = json(&fx.path, &["show", "K7M39QW2X4T"], 2);
    assert_eq!(doc["error"]["code"], "not-found", "{doc}");
}

#[test]
fn an_exact_id_goes_before_the_prefix_of_a_longer_id() {
    let fx = fixture();
    record(&fx, TWELVE);
    record(&fx, THIRTEEN);
    let doc = json(&fx.path, &["show", TWELVE], 0);
    assert_eq!(doc["data"]["change"]["id"], TWELVE, "{doc}");
    let doc = json(&fx.path, &["show", THIRTEEN], 0);
    assert_eq!(doc["data"]["change"]["id"], THIRTEEN, "{doc}");
    // a prefix that is no id of its own still must be unique
    let doc = json(&fx.path, &["show", "k7m39qw2x4t"], 2);
    assert_eq!(doc["error"]["code"], "ambiguous-id", "{doc}");
    record(&fx, "P2WQ8F1C0D9E0");
    let doc = json(&fx.path, &["show", "p2wq"], 0);
    assert_eq!(doc["data"]["change"]["id"], "P2WQ8F1C0D9E0", "{doc}");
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

/// `stw ARGS --json` in `dir`, which must exit 0.
fn run(dir: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .env_remove("STW_AGENT")
        .env("STW_ACTOR", "script")
        .env_remove("STW_MODEL")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

#[test]
fn a_new_13_character_change_runs_its_whole_life_next_to_a_12_character_one() {
    let fx = repo();
    record(&fx, TWELVE);
    let remote = crate::common::tempdir();
    let bare = remote.path().join("remote.git");
    git(&fx.path, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    fx.set_origin_url(bare.to_str().unwrap());

    let (id, ws) = start(&fx.path);
    assert_eq!(id.len(), 13, "{id}");
    // a 12 character id that is a real prefix of the new one
    let prefix = id[..12].to_string();
    record(&fx, &prefix);
    let shown = json(&fx.path, &["show", &prefix], 0);
    assert_eq!(shown["data"]["change"]["id"], prefix.as_str(), "{shown}");
    put(&ws, "one", "one\n");
    git(&ws, &["add", "-N", "one"]);
    let out = stw(&ws, &["commit", "-m", "one"]);
    assert!(out.status.success(), "{out:?}");
    json(&ws, &["save", &id], 0);
    let message = git(&ws, &["log", "-1", "--format=%B"]);
    assert!(message.contains(&format!("Stw-Id: {id}")), "{message}");
    let head = git(&ws, &["rev-parse", "HEAD"]);

    run(&fx.path, &["claim", &id, "--as", "author-1"]);
    run(&fx.path, &["review", "start", &id, "--as", "author-1"]);
    let why = fx.path.join(".git/why.txt");
    fs::write(&why, "Checked the head.").unwrap();
    run(
        &fx.path,
        &[
            "review",
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            why.to_str().unwrap(),
            "--as",
            "rev-1",
        ],
    );
    let sent = run(
        &fx.path,
        &[
            "message", "send", "--as", "rev-1", "--to", "author-1", "--change", &id, "-m", "ok",
        ],
    );
    let listed = run(&fx.path, &["message", "list", "--as", "author-1"]);
    // The automatic vote notice and the manual message can share a second.
    // Their ids break ties, so either can come first.
    let messages = listed["data"]["items"].as_array().unwrap();
    assert_eq!(messages.len(), 2, "{listed}");
    let manual = messages
        .iter()
        .find(|m| m["id"] == sent["data"]["items"][0]["messages"][0]["id"])
        .unwrap();
    assert_eq!(manual["change"], id.as_str(), "{listed}");
    assert_eq!(manual["text"], "ok");
    let notice = messages
        .iter()
        .find(|m| m["id"] != sent["data"]["items"][0]["messages"][0]["id"])
        .unwrap();
    assert_eq!(notice["change"], id.as_str(), "{listed}");
    assert_eq!(notice["from"], "rev-1");
    assert!(
        notice["text"].as_str().unwrap().contains("Code-Review=+2"),
        "{listed}"
    );
    let plan = json(
        &fx.path,
        &["publish", &id, "--branch", "work", "--dry-run"],
        0,
    );
    assert_eq!(plan["outcome"], "planned", "{plan}");

    put(&fx.path, "advance", "target\n");
    git(&fx.path, &["add", "advance"]);
    git(&fx.path, &["commit", "-qm", "target"]);
    let onto = git(&fx.path, &["rev-parse", "main"]);
    let prepared = json(
        &fx.path,
        &[
            "prepare",
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            &head,
            "--expect-target",
            &onto,
        ],
        0,
    );
    assert_eq!(prepared["disposition"], "rebased", "{prepared}");

    let state = remote.path().join("watch-state");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "watch",
            "--changes",
            "--once",
            "--change",
            &id,
            "--state-dir",
        ])
        .arg(&state)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let events = String::from_utf8_lossy(&out.stdout);
    assert!(events.contains(&id) && !events.contains(TWELVE), "{events}");

    json(&fx.path, &["land", &id], 0);
    json(&fx.path, &["reopen", &id], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["id"], id.as_str(), "{shown}");
    assert_eq!(shown["data"]["change"]["status"], "open", "{shown}");
    let mut expected = vec![TWELVE.to_string(), prefix, id.clone()];
    expected.sort();
    assert_eq!(ids(&fx), expected);

    // Purge takes the worktree of the 13 character change and none of its 12 character neighbours.
    json(&fx.path, &["abandon", &id], 0);
    let plan = json(&fx.path, &["purge", "--older-than", "0d"], 0);
    let deleted: Vec<&str> = plan["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["decision"] == "delete")
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    assert!(
        !deleted.is_empty() && deleted.iter().all(|d| *d == id),
        "{plan}"
    );
    let sum = plan["plan_sum"].as_str().unwrap();
    let applied = ["purge", "--older-than", "0d", "--apply", "--plan-sum", sum];
    json(&fx.path, &applied, 0);
    assert_eq!(ids(&fx), expected);
}
