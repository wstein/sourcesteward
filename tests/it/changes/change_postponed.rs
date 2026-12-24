//! The Postponed state (D-20261223-168): set and ended by `change set`, shown everywhere, and refusing work.
use std::path::Path;

use serde_json::{json, Value};

use super::change::{commit, fixture, git, json as change, start, stw};

/// `stw` outside `change`, with the given agent.
fn plain(repo: &Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env("STW_AGENT", "author-1")
        .env_remove("STW_MODEL")
        .stdin(std::process::Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

fn plain_json(repo: &Path, args: &[&str], exit: i32) -> Value {
    let output = plain(repo, &[args, &["--json"]].concat());
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// One cycle of `stw watch --changes`: its events of one kind and the count of all.
fn watched(repo: &Path, dir: &Path) -> (Vec<Value>, usize) {
    let output = plain(
        repo,
        &[
            "watch",
            "--changes",
            "--once",
            "--state-dir",
            dir.to_str().unwrap(),
        ],
    );
    assert!(output.status.success(), "{output:?}");
    let events: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let found = events
        .iter()
        .filter(|e| e["kind"] == "postponed-changed")
        .cloned()
        .collect();
    (found, events.len())
}

fn set(repo: &Path, id: &str, args: &[&str], exit: i32) -> Value {
    let mut all = vec!["set", id];
    all.extend_from_slice(args);
    change(repo, &all, exit)
}

fn shown(repo: &Path, id: &str) -> Value {
    change(repo, &["show", id], 0)["change"].clone()
}

fn text(repo: &Path, args: &[&str]) -> String {
    String::from_utf8(stw(repo, args).stdout).unwrap()
}

#[test]
fn a_reason_sets_the_state_and_every_view_names_it() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    assert_eq!(shown(&fx.path, &id)["postponed"], Value::Null);
    let planned = set(
        &fx.path,
        &id,
        &["--postponed", "waits for WI-9", "--dry-run"],
        0,
    );
    assert_eq!(planned["outcome"], "planned", "{planned}");
    assert_eq!(shown(&fx.path, &id)["postponed"], Value::Null);

    let said = text(&fx.path, &["set", &id, "--postponed", " waits for WI-9 "]);
    assert!(said.contains("stw undo does not take this back"), "{said}");
    let doc = shown(&fx.path, &id);
    assert_eq!(doc["postponed"]["reason"], "waits for WI-9", "{doc}");
    assert!(
        doc["postponed"]["since"].as_u64().unwrap() > 1_700_000_000,
        "{doc}"
    );
    assert_eq!(doc["status"], "open", "an older stw reads an open change");
    let show = text(&fx.path, &["show", &id]);
    assert!(
        show.contains("postponed       waits for WI-9 (since 20"),
        "{show}"
    );
    assert_eq!(
        set(&fx.path, &id, &["--postponed", "waits for WI-9"], 0)["outcome"],
        "unchanged"
    );
    // a new reason keeps the start of the state
    let changed = set(&fx.path, &id, &["--postponed", "other"], 0);
    assert_eq!(
        changed["change"]["postponed"]["since"],
        doc["postponed"]["since"]
    );

    let done = set(&fx.path, &id, &["--no-postponed"], 0);
    assert_eq!(
        (&done["outcome"], &done["change"]["postponed"]),
        (&json!("done"), &Value::Null)
    );
    assert_eq!(
        set(&fx.path, &id, &["--no-postponed"], 0)["outcome"],
        "unchanged"
    );
}

#[test]
fn a_blank_or_long_reason_and_both_options_are_refused() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let long = "x".repeat(241);
    for reason in ["", "  ", "a\nb", long.as_str()] {
        let refused = set(&fx.path, &id, &[&format!("--postponed={reason}")], 2);
        assert_eq!(refused["error"]["code"], "bad-reason", "{refused}");
        assert!(
            refused["next"].to_string().contains("--postponed"),
            "{refused}"
        );
    }
    let both = stw(
        &fx.path,
        &["set", &id, "--postponed", "r", "--no-postponed"],
    );
    assert_eq!(both.status.code(), Some(2));
    assert_eq!(shown(&fx.path, &id)["postponed"], Value::Null);
}

#[test]
fn a_postponed_change_is_not_counted_as_open_and_ends_the_list() {
    let fx = fixture();
    let (first, _) = start(&fx.path);
    let (second, _) = start(&fx.path);
    let (third, _) = start(&fx.path);
    let ids = |listed: &Value| -> Vec<String> {
        listed["changes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let before = ids(&change(&fx.path, &["list"], 0));
    set(&fx.path, &before[0], &["--postponed", "later"], 0);
    let after = ids(&change(&fx.path, &["list"], 0));
    assert_eq!(
        after,
        [before[1].clone(), before[2].clone(), before[0].clone()]
    );
    assert_eq!([&first, &second, &third].len(), 3);
    let listed = text(&fx.path, &["list"]);
    assert!(
        listed.starts_with("2 open changes, 1 postponed\n"),
        "{listed}"
    );
    let line = listed
        .lines()
        .find(|line| line.contains("(postponed: later)"))
        .unwrap();
    assert!(line.contains(" postponed "), "{listed}");
    // closing ends what the views say; the record keeps the fact for a reopen
    change(&fx.path, &["abandon", &before[0]], 0);
    assert_eq!(shown(&fx.path, &before[0])["postponed"], Value::Null);
    change(&fx.path, &["reopen", &before[0]], 0);
    assert_eq!(shown(&fx.path, &before[0])["postponed"]["reason"], "later");
}

#[test]
fn work_is_refused_until_the_state_is_ended() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "f\n", &format!("Add f\n\nStw-Id: {id}"));
    change(&ws, &["save"], 0);
    set(&fx.path, &id, &["--postponed", "later"], 0);
    // nothing new: nothing to refuse
    assert_eq!(change(&ws, &["save"], 0)["outcome"], "unchanged");
    commit(&ws, "g", "g\n", &format!("Add g\n\nStw-Id: {id}"));
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let saved = shown(&fx.path, &id)["head"].clone();
    for args in [&["save"][..], &["save", "--dry-run"]] {
        let refused = change(&ws, args, 1);
        assert_eq!(refused["error"]["code"], "postponed", "{refused}");
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("is postponed: later; end it with"),
            "{message}"
        );
        assert!(
            refused["next"].to_string().contains("--no-postponed"),
            "{refused}"
        );
    }
    let reword = change(&ws, &["rewrite", "reword", "HEAD", "-m", "Other"], 1);
    assert_eq!(reword["error"]["code"], "postponed", "{reword}");
    let land = change(&fx.path, &["land", &id, "--into", "main"], 1);
    assert_eq!(land["error"]["code"], "postponed", "{land}");
    let review = plain_json(&ws, &["review", "start", "--reviewer", "rev"], 1);
    assert_eq!(review["code"], "postponed", "{review}");
    assert!(
        review["message"]
            .as_str()
            .unwrap()
            .contains("--no-postponed"),
        "{review}"
    );
    let status = plain_json(&ws, &["review", "status", &id], 0);
    assert_eq!(
        status["subjects"][0]["postponed"]["reason"], "later",
        "{status}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(shown(&fx.path, &id)["head"], saved);
    set(&fx.path, &id, &["--no-postponed"], 0);
    assert_eq!(change(&ws, &["save"], 0)["outcome"], "done");
}

#[test]
fn watch_tells_the_start_and_the_end_once() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let dir = fx.path.parent().unwrap().join("watch-state-postponed");
    watched(&fx.path, &dir);
    set(&fx.path, &id, &["--postponed", "later"], 0);
    let since = shown(&fx.path, &id)["postponed"]["since"].clone();
    let (events, _) = watched(&fx.path, &dir);
    assert_eq!(
        events[0]["details"]["detail"],
        json!({"postponed": true, "reason": "later", "since": since})
    );
    assert_eq!(watched(&fx.path, &dir).1, 0);
    set(&fx.path, &id, &["--no-postponed"], 0);
    // whoever says so is named
    let named = plain_json(&fx.path, &["change", "set", &id, "--postponed", "again"], 0);
    assert_eq!(named["change"]["postponed"]["by"], "author-1", "{named}");
    plain_json(&fx.path, &["change", "set", &id, "--no-postponed"], 0);
    watched(&fx.path, &dir);
    set(&fx.path, &id, &["--postponed", "later"], 0);
    watched(&fx.path, &dir);
    set(&fx.path, &id, &["--no-postponed"], 0);
    let (events, _) = watched(&fx.path, &dir);
    assert_eq!(
        events[0]["details"]["detail"],
        json!({"postponed": false, "reason": null, "since": null})
    );
    assert_eq!(watched(&fx.path, &dir).1, 0);
}
