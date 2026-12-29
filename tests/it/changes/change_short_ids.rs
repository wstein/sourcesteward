//! Short ids of changes: the shortest unique prefix in every display, an open change first when a
//! prefix names several, and the full id wherever it is stored. Planted ids start at `G` so that
//! the id of a real change never shares more than its first characters with them.
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

use super::change::{commit, fixture, git, json as change, record, reference, start, stw, text};
use crate::common::Fx;

const OPEN_A: &str = "GGGG1234567AB";
const OPEN_B: &str = "GGGG1299999XY";
const CLOSED_C: &str = "GGGG1300000CD";
/// Its first eight characters belong to `OPEN_A`.
const CLOSED_D: &str = "GGGG1234999ZZ";

/// A record with the head and facts of `from` under the id `to`, live or closed.
fn plant(fx: &Fx, from: &str, to: &str, closed: bool) {
    let mut meta = record(fx, from);
    meta["id"] = json!(to);
    let file = fx.path.join(format!(".git/plant-{to}.json"));
    std::fs::write(&file, meta.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    let head = reference(fx, from, "head");
    let namespace = if closed {
        "refs/stw/recovery"
    } else {
        "refs/stw/changes"
    };
    for (leaf, value) in [("head", head), ("meta", blob)] {
        git(
            &fx.path,
            &["update-ref", &format!("{namespace}/{to}/{leaf}"), &value],
        );
    }
}

/// A repository with one real change and the planted ones.
fn planted(open: &[&str], closed: &[&str]) -> (Fx, String, std::path::PathBuf) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    for to in open {
        plant(&fx, &id, to, false);
    }
    for to in closed {
        plant(&fx, &id, to, true);
    }
    (fx, id, ws)
}

fn listed(fx: &Fx) -> Vec<(String, String)> {
    let doc = change(&fx.path, &["list", "--all"], 0);
    doc["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (text(&c["id"]), text(&c["short_id"])))
        .collect()
}

fn short_of(rows: &[(String, String)], id: &str) -> String {
    rows.iter()
        .find(|(full, _)| full == id)
        .unwrap_or_else(|| panic!("{id} is not listed: {rows:?}"))
        .1
        .clone()
}

fn stderr(dir: &Path, args: &[&str]) -> String {
    let out = stw(dir, args);
    assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn an_open_change_has_the_shortest_prefix_among_the_open_and_a_closed_one_avoids_the_open() {
    let (fx, id, _) = planted(&[OPEN_A], &[CLOSED_C]);
    let rows = listed(&fx);
    assert_eq!(short_of(&rows, OPEN_A), "GGGG");
    assert_eq!(short_of(&rows, CLOSED_C), "GGGG13");
    assert_eq!(short_of(&rows, &id), &id[..4]);
    // the list shows the short ids and no full id of a planted change
    let out = stw(&fx.path, &["list", "--all"]);
    let output = String::from_utf8(out.stdout).unwrap();
    // the table ends where the findings and the next commands begin; those name full ids
    let table = output.split("\nfindings").next().unwrap().to_string();
    let firsts: Vec<&str> = table
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    assert!(
        firsts.contains(&"GGGG") && firsts.contains(&"GGGG13"),
        "{table}"
    );
    assert!(
        !table.contains(OPEN_A) && !table.contains(CLOSED_C),
        "{table}"
    );
}

#[test]
fn two_open_changes_with_the_same_start_get_longer_prefixes() {
    let (fx, _, _) = planted(&[OPEN_A, OPEN_B], &[CLOSED_C, CLOSED_D]);
    let rows = listed(&fx);
    assert_eq!(short_of(&rows, OPEN_A), "GGGG123");
    assert_eq!(short_of(&rows, OPEN_B), "GGGG129");
    assert_eq!(short_of(&rows, CLOSED_C), "GGGG13");
    // no open change starts with it: `GGGG1234` and `GGGG12349` differ in the ninth character
    assert_eq!(short_of(&rows, CLOSED_D), "GGGG12349");
}

#[test]
fn the_display_is_a_function_of_the_set_of_ids_and_phases() {
    let (fx, _, _) = planted(&[OPEN_A, OPEN_B], &[CLOSED_C]);
    let first = listed(&fx);
    let table = |fx: &Fx| String::from_utf8(stw(&fx.path, &["list", "--all"]).stdout).unwrap();
    assert_eq!(table(&fx), table(&fx));
    // refs written in another order give the same short ids
    let (other, _, _) = planted(&[OPEN_B, OPEN_A], &[CLOSED_C]);
    let second = listed(&other);
    for id in [OPEN_A, OPEN_B, CLOSED_C] {
        assert_eq!(short_of(&first, id), short_of(&second, id), "{id}");
    }
}

#[test]
fn a_prefix_that_names_an_open_and_a_closed_change_names_the_open_one_and_says_so() {
    let (fx, _, _) = planted(&[OPEN_A], &[CLOSED_C]);
    let doc = change(&fx.path, &["show", "GGGG"], 0);
    assert_eq!(doc["data"]["change"]["id"], OPEN_A, "{doc}");
    assert_eq!(doc["data"]["change"]["short_id"], "GGGG");
    let notes = doc["notices"].as_array().unwrap();
    assert_eq!(notes.len(), 1, "{doc}");
    let note = text(&notes[0]["message"]);
    assert!(
        note.contains(OPEN_A) && note.contains(CLOSED_C) && note.contains("closed"),
        "{note}"
    );
    // the same line goes to stderr in text mode, stdout stays the report
    let err = stderr(&fx.path, &["show", "GGGG1"]);
    assert!(err.contains(OPEN_A) && err.contains("closed"), "{err}");
    // the short id of a closed change names it
    let doc = change(&fx.path, &["show", "GGGG13"], 0);
    assert_eq!(doc["data"]["change"]["id"], CLOSED_C, "{doc}");
    assert!(doc["notices"] == serde_json::json!([]), "{doc}");
    // a full id never prints a note
    let doc = change(&fx.path, &["show", OPEN_A], 0);
    assert!(doc["notices"] == serde_json::json!([]), "{doc}");
}

#[test]
fn a_prefix_that_names_two_open_changes_stays_ambiguous_and_lists_the_candidates() {
    let (fx, _, _) = planted(&[OPEN_A, OPEN_B], &[CLOSED_C]);
    let doc = change(&fx.path, &["show", "GGGG12"], 2);
    assert_eq!(doc["error"]["code"], "ambiguous-id", "{doc}");
    let message = text(&doc["error"]["message"]);
    assert!(
        message.contains(OPEN_A) && message.contains(OPEN_B),
        "{message}"
    );
    // with the closed one among the matches it is listed, too
    let doc = change(&fx.path, &["show", "GGGG1"], 2);
    assert_eq!(doc["error"]["code"], "ambiguous-id", "{doc}");
    assert!(text(&doc["error"]["message"]).contains(CLOSED_C), "{doc}");
}

#[test]
fn a_prefix_below_the_minimum_is_refused() {
    let (fx, _, _) = planted(&[OPEN_A], &[]);
    let doc = change(&fx.path, &["show", "GGG"], 2);
    assert_eq!(doc["error"]["code"], "bad-id", "{doc}");
}

#[test]
fn the_full_id_stays_in_the_trailer_and_the_record() {
    let (fx, id, ws) = planted(&[], &[]);
    // a closed change that shares eight characters makes the open one longer than four, never the full id
    let twin = format!("{}ZZZZZ", &id[..8]);
    plant(&fx, &id, &twin, true);
    let head = commit(&ws, "f", "f\n", "work");
    change(&fx.path, &["save", &id], 0);
    let message = git(&fx.path, &["log", "-1", "--format=%B", &head]);
    assert!(message.contains(&format!("Stw-Id: {id}")), "{message}");
    assert_eq!(record(&fx, &id)["id"], id.as_str());
    let doc = change(&fx.path, &["show", &id[..4]], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str(), "{doc}");
    assert_eq!(doc["data"]["change"]["short_id"], &id[..4]);
    let out = stw(&fx.path, &["show", &id]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(
        shown.starts_with(&format!("change {} ", &id[..4])),
        "{shown}"
    );
    assert!(shown.contains(&format!("  {:<15} {id}", "id")), "{shown}");
    assert!(!shown.contains("Stw-Id"), "{shown}");
}

fn review_text(repo: &Path, agent: &str, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env_remove("STW_MODEL")
        .arg("review")
        .args(args)
        .args(["--as", agent])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{args:?} {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn review_json(repo: &Path, agent: &str, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env_remove("STW_MODEL")
        .arg("review")
        .args(args)
        .args(["--as", agent, "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{args:?} {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn review_status_and_inbox_show_the_short_id_and_keep_the_full_one_in_json() {
    let (fx, id, ws) = planted(&[], &[]);
    plant(&fx, &id, &format!("{}ZZZZZ", &id[..8]), true);
    commit(&ws, "notes.txt", "one\n", "Work one");
    change(&fx.path, &["save", &id], 0);
    review_json(
        &fx.path,
        "coordinator",
        &["start", &id, "--model", "Terra/1", "--reviewer", "sol-1"],
    );
    let short = &id[..4];
    let doc = review_json(&fx.path, "sol-1", &["status", &id]);
    assert_eq!(doc["data"]["items"][0]["id"], id, "{doc}");
    assert_eq!(doc["data"]["items"][0]["short_id"], short, "{doc}");
    let shown = review_text(&fx.path, "sol-1", &["status", &id]);
    assert!(shown.starts_with(&format!("change:{short} ")), "{shown}");
    let doc = review_json(&fx.path, "sol-1", &["inbox"]);
    assert_eq!(doc["data"]["items"][0]["id"], id, "{doc}");
    assert_eq!(doc["data"]["items"][0]["short_id"], short, "{doc}");
    let shown = review_text(&fx.path, "sol-1", &["inbox"]);
    assert!(shown.contains(&format!(" change:{short} ")), "{shown}");
    // `change:` takes the short id, as it took a prefix before
    let doc = review_json(&fx.path, "sol-1", &["status", &format!("change:{short}")]);
    assert_eq!(doc["data"]["items"][0]["id"], id, "{doc}");
}

#[test]
fn ids_of_12_13_and_64_characters_mix() {
    const TWELVE: &str = "K7M39QW2X4TB";
    const THIRTEEN: &str = "K7M39QW2X4TB0";
    let long = format!("P{}", "7".repeat(63));
    let long_closed = format!("P{}8", "7".repeat(62));
    let (fx, id, _) = planted(&[TWELVE, THIRTEEN, &long], &[&long_closed]);
    let rows = listed(&fx);
    // an id that is the prefix of another one is shown in full, so is each of the two
    assert_eq!(short_of(&rows, TWELVE), TWELVE);
    assert_eq!(short_of(&rows, THIRTEEN), THIRTEEN);
    // the open one is short, the closed one shares 63 characters with an open one
    assert_eq!(short_of(&rows, &long), "P777");
    assert_eq!(short_of(&rows, &long_closed), long_closed);
    assert_eq!(short_of(&rows, &id), &id[..4]);
    // every full id names itself
    for full in [TWELVE, THIRTEEN, long.as_str(), long_closed.as_str()] {
        let doc = change(&fx.path, &["show", full], 0);
        assert_eq!(doc["data"]["change"]["id"], full, "{doc}");
    }
    // a prefix of both the 12 and the 13 character id is ambiguous; the open one wins over the closed 64
    let doc = change(&fx.path, &["show", "K7M39QW2X4T"], 2);
    assert_eq!(doc["error"]["code"], "ambiguous-id", "{doc}");
    let doc = change(&fx.path, &["show", "P777"], 0);
    assert_eq!(doc["data"]["change"]["id"], long.as_str(), "{doc}");
    assert!(
        text(&doc["notices"][0]["message"]).contains(&long_closed),
        "{doc}"
    );
}

const PROBE_OPEN: &str = "XZ88V3Y8QCZV";
const PROBE_CLOSED: &str = "XZ88V3Y800000";

/// The prefix `XZ88` fits one open and one closed change: the case of the review probe (D-31b).
fn probe() -> (Fx, String) {
    let (fx, _, _) = planted(&[PROBE_OPEN], &[PROBE_CLOSED]);
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    (fx, head)
}

/// Each command that changes a change or its record, with the prefix `XZ88` in place of `ID`.
fn writing_commands(head: &str) -> Vec<Vec<String>> {
    let v = |args: &[&str]| args.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    vec![
        v(&["abandon", "ID"]),
        v(&["reopen", "ID"]),
        v(&["land", "ID", "--dry-run"]),
        v(&["publish", "ID", "--dry-run"]),
        v(&[
            "prepare",
            "ID",
            "--into",
            "main",
            "--expect-head",
            head,
            "--expect-target",
            head,
        ]),
        v(&["set", "ID", "--wi", "WI-1"]),
        v(&["label", "ID", "add", "x"]),
        v(&["save", "ID"]),
        v(&["repair", "ID", "--dry-run"]),
        v(&["commit", "ID", "-m", "x"]),
        v(&["reconcile", "ID", "--dry-run"]),
    ]
}

fn with_id(args: &[String], id: &str) -> Vec<String> {
    args.iter()
        .map(|a| if a == "ID" { id.to_string() } else { a.clone() })
        .collect()
}

fn doc_of(fx: &Fx, args: &[String]) -> (Option<i32>, Value) {
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    args.push("--json");
    let out = stw(&fx.path, &args);
    let doc =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{args:?}: {e}: {out:?}"));
    (out.status.code(), doc)
}

#[test]
fn a_command_that_writes_refuses_a_prefix_that_only_the_open_first_rule_resolves() {
    let (fx, head) = probe();
    for args in writing_commands(&head) {
        let before = super::change::state(&fx);
        let (code, doc) = doc_of(&fx, &with_id(&args, "XZ88"));
        assert_eq!(code, Some(2), "{args:?}: {doc}");
        assert_eq!(doc["error"]["code"], "needs-full-id", "{args:?}: {doc}");
        let message = text(&doc["error"]["message"]);
        assert!(
            message.contains(PROBE_OPEN) && message.contains(PROBE_CLOSED),
            "{args:?}: {message}"
        );
        assert!(
            message.contains("the full id XZ88V3Y8QCZV or the longer prefix XZ88V3Y8Q"),
            "{args:?}: {message}"
        );
        assert!(
            if doc["schema_version"] == 5 {
                doc["notices"] == serde_json::json!([])
            } else {
                doc.get("notes").is_none()
            },
            "{args:?}: {doc}"
        );
        assert_eq!(super::change::state(&fx), before, "{args:?} wrote");
    }
}

#[test]
fn a_full_id_and_a_prefix_without_a_closed_match_still_reach_the_command() {
    let (fx, head) = probe();
    for args in writing_commands(&head) {
        // the same commands with an id that needs no precedence get past the lookup
        for typed in [PROBE_OPEN, "XZ88V3Y8Q"] {
            let (_, doc) = doc_of(&fx, &with_id(&args, typed));
            assert_ne!(
                doc["error"]["code"], "needs-full-id",
                "{args:?} {typed}: {doc}"
            );
            assert_ne!(
                doc["error"]["code"], "ambiguous-id",
                "{args:?} {typed}: {doc}"
            );
            assert_ne!(doc["error"]["code"], "bad-id", "{args:?} {typed}: {doc}");
            assert!(
                if doc["schema_version"] == 5 {
                    doc["notices"] == serde_json::json!([])
                } else {
                    doc.get("notes").is_none()
                },
                "{args:?} {typed}: {doc}"
            );
        }
    }
}

#[test]
fn a_command_that_only_reads_keeps_the_precedence() {
    let (fx, _) = probe();
    let doc = change(&fx.path, &["show", "XZ88"], 0);
    assert_eq!(doc["data"]["change"]["id"], PROBE_OPEN, "{doc}");
    assert!(
        text(&doc["notices"][0]["message"]).contains(PROBE_CLOSED),
        "{doc}"
    );
    let doc = change(&fx.path, &["label", "XZ88", "list"], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["change"], PROBE_OPEN,
        "{doc}"
    );
    let args: Vec<String> = ["check", "XZ88", "--base", "HEAD"]
        .map(String::from)
        .to_vec();
    let (_, doc) = doc_of(&fx, &args);
    assert_ne!(doc["error"]["code"], "needs-full-id", "{doc}");
}

#[test]
fn review_commands_that_write_refuse_such_a_prefix_and_status_reads_it() {
    let (fx, head) = probe();
    for args in [
        vec!["start", "change:XZ88"],
        vec!["abandon", "change:XZ88"],
        vec![
            "resolve",
            "--head",
            &head,
            "c1",
            "--resolved",
            "--by-change",
            "XZ88",
            "--by-head",
            &head,
        ],
    ] {
        let before = super::change::state(&fx);
        let mut all = args.clone();
        all.extend(["--as", "coordinator", "--json"]);
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env_remove("STW_MODEL")
            .arg("review")
            .args(&all)
            .output()
            .unwrap();
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {doc}");
        let error = if args[0] == "start" {
            &doc
        } else {
            &doc["error"]
        };
        assert_eq!(error["code"], "needs-full-id", "{args:?}: {doc}");
        assert!(text(&error["message"]).contains(PROBE_OPEN), "{doc}");
        assert_eq!(super::change::state(&fx), before, "{args:?} wrote");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env_remove("STW_MODEL")
        .args(["review", "status", "change:XZ88", "--as", "x", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_ne!(doc["code"], "needs-full-id", "{doc}");
    assert_eq!(doc["notices"].as_array().map(Vec::len), Some(1), "{doc}");
}
