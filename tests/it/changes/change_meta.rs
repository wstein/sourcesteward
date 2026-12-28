//! The work item and the topic of a Change: set at start or later, shown by list, show, status and review status.
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

use super::change::{commit, fixture, git, json as change, start, stw as change_cmd};

const ISSUE: &str = "wstein/whr-anchorage#26";

fn started(repo: &Path, extra: &[&str]) -> Value {
    let mut args = vec!["start", "--name", "work"];
    args.extend_from_slice(extra);
    change(repo, &args, 0)
}

fn shown(repo: &Path, id: &str) -> Value {
    change(repo, &["show", id], 0)["data"]["change"].clone()
}

fn set(repo: &Path, id: &str, args: &[&str], exit: i32) -> Value {
    let mut all = vec!["set", id];
    all.extend_from_slice(args);
    change(repo, &all, exit)
}

#[test]
fn a_change_without_metadata_shows_null_fields() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let doc = shown(&fx.path, &id);
    assert_eq!(doc["work_item"], Value::Null, "{doc}");
    assert_eq!(doc["topic"], Value::Null, "{doc}");
    assert!(doc.as_object().unwrap().contains_key("work_item"), "{doc}");
    assert!(doc.as_object().unwrap().contains_key("topic"), "{doc}");
    let listed = change(&fx.path, &["list"], 0);
    assert_eq!(listed["data"]["items"][0]["work_item"], Value::Null);
    assert_eq!(listed["data"]["items"][0]["topic"], Value::Null);
}

#[test]
fn start_records_both_and_list_and_show_report_them() {
    let fx = fixture();
    let started = started(&fx.path, &["--wi", "WI-142", "--topic", "stack-1"]);
    assert_eq!(started["change"]["work_item"], "WI-142", "{started}");
    assert_eq!(started["change"]["topic"], "stack-1");
    let id = started["change"]["id"].as_str().unwrap();
    let doc = shown(&fx.path, id);
    assert_eq!(
        (&doc["work_item"], &doc["topic"]),
        (&json!("WI-142"), &json!("stack-1"))
    );
    let listed = change(&fx.path, &["list"], 0);
    assert_eq!(listed["data"]["items"][0]["work_item"], "WI-142");
    assert_eq!(listed["data"]["items"][0]["topic"], "stack-1");
    let text = String::from_utf8(change_cmd(&fx.path, &["list"]).stdout).unwrap();
    assert!(
        text.contains("WI-142") && text.contains("stack-1"),
        "{text}"
    );
    let text = String::from_utf8(change_cmd(&fx.path, &["show", id]).stdout).unwrap();
    assert!(
        text.contains("work_item") && text.contains("WI-142"),
        "{text}"
    );
    assert!(text.contains("topic") && text.contains("stack-1"), "{text}");
}

#[test]
fn the_metadata_is_a_record_fact_and_never_a_commit_trailer() {
    let fx = fixture();
    let started = started(&fx.path, &["--wi", ISSUE, "--topic", "t"]);
    let id = started["change"]["id"].as_str().unwrap();
    let ws = Path::new(started["change"]["worktree"].as_str().unwrap());
    commit(ws, "f", "f\n", &format!("Add f\n\nStw-Id: {id}"));
    let message = git(ws, &["log", "-1", "--format=%B"]);
    assert!(
        !message.contains(ISSUE) && !message.contains("Topic"),
        "{message}"
    );
    let doc = change(&fx.path, &["show", id], 0);
    let kinds: Vec<&str> = doc["data"]["change"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|fact| fact["kind"].as_str())
        .collect();
    assert!(
        kinds.contains(&"work_item")
            && kinds.contains(&"topic")
            && !kinds
                .iter()
                .any(|kind| matches!(*kind, "author" | "commits" | "first")),
        "{kinds:?}"
    );
}

#[test]
fn both_forms_of_a_work_item_are_accepted() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    for (value, stored) in [
        ("WI-1", "WI-1"),
        ("WI-0042", "WI-42"),
        (ISSUE, ISSUE),
        ("a/b#1", "a/b#1"),
        ("A-1x/r_e-po.git#987654", "A-1x/r_e-po.git#987654"),
    ] {
        let doc = set(&fx.path, &id, &[&format!("--wi={value}")], 0);
        assert_eq!(
            doc["data"]["items"][0]["changes"][0]["work_item"], stored,
            "{value}: {doc}"
        );
    }
}

#[test]
fn any_other_work_item_is_refused_with_bad_work_item_and_writes_nothing() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let before = shown(&fx.path, &id);
    for value in [
        "wi-1",
        "WI-",
        "WI-1a",
        "WI 1",
        "#26",
        "26",
        "a/b",
        "a/b#",
        "a/b#0",
        "a/b#01",
        "a/b#x",
        "a b/c#1",
        "-a/b#1",
        "a-/b#1",
        "a/b/c#1",
        "a/.#1",
        "a/..#1",
        "WI-1\n",
        "WI-1234567890123",
        "https://github.com/a/b/issues/1",
        "a/b#1 ",
        "ä/b#1",
        "WI-1,WI-2",
        "",
    ] {
        if value.is_empty() {
            continue;
        }
        let doc = set(&fx.path, &id, &[&format!("--wi={value}")], 2);
        assert_eq!(doc["error"]["code"], "bad-work-item", "{value:?}: {doc}");
    }
    assert_eq!(shown(&fx.path, &id), before);
}

#[test]
fn a_refused_start_value_creates_no_change_and_no_worktree() {
    let fx = fixture();
    for args in [["--wi", "nope"], ["--topic", "Bad Topic"]] {
        let mut all = vec!["start", "--name", "work"];
        all.extend_from_slice(&args);
        let doc = change(&fx.path, &all, 2);
        assert!(
            ["bad-work-item", "bad-topic"].contains(&doc["error"]["code"].as_str().unwrap()),
            "{doc}"
        );
    }
    assert_eq!(change(&fx.path, &["list"], 0)["data"]["items"], json!([]));
    assert!(!fx.path.join(".worktrees").exists());
}

#[test]
fn a_topic_is_a_short_lowercase_slug() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    for value in ["a", "stack-1", "0", &"a".repeat(40)] {
        let doc = set(&fx.path, &id, &[&format!("--topic={value}")], 0);
        assert_eq!(
            doc["data"]["items"][0]["changes"][0]["topic"], value,
            "{value}"
        );
    }
    let too_long = "a".repeat(41);
    for value in [
        "Upper",
        "a b",
        "a--b",
        "-a",
        "a-",
        "a_b",
        "a/b",
        "ä",
        "a\n",
        too_long.as_str(),
    ] {
        let doc = set(&fx.path, &id, &[&format!("--topic={value}")], 2);
        assert_eq!(doc["error"]["code"], "bad-topic", "{value:?}: {doc}");
    }
}

#[test]
fn set_replaces_and_an_empty_value_removes() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    set(&fx.path, &id, &["--wi", "WI-1", "--topic", "one"], 0);
    let doc = set(&fx.path, &id, &["--topic", "two"], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["work_item"], "WI-1",
        "a field that is not named stays: {doc}"
    );
    assert_eq!(doc["data"]["items"][0]["changes"][0]["topic"], "two");
    let doc = set(&fx.path, &id, &["--topic", ""], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["topic"],
        Value::Null,
        "{doc}"
    );
    assert_eq!(doc["data"]["items"][0]["changes"][0]["work_item"], "WI-1");
    let doc = set(&fx.path, &id, &["--wi", ""], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["work_item"],
        Value::Null,
        "{doc}"
    );
    assert_eq!(shown(&fx.path, &id)["work_item"], Value::Null);
    assert_eq!(shown(&fx.path, &id)["topic"], Value::Null);
}

#[test]
fn metadata_history_retains_the_latest_sixteen_facts_of_each_kind() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    for number in 1..=17 {
        let wi = format!("WI-{number}");
        let topic = format!("topic-{number}");
        set(&fx.path, &id, &["--wi", &wi, "--topic", &topic], 0);
    }
    let doc = shown(&fx.path, &id);
    let history = doc["history"].as_array().unwrap();
    for (kind, prefix) in [("work_item", "WI-"), ("topic", "topic-")] {
        let values: Vec<&str> = history
            .iter()
            .filter(|fact| fact["kind"] == kind)
            .map(|fact| fact["value"].as_str().unwrap())
            .collect();
        let expected: Vec<String> = (2..=17).map(|number| format!("{prefix}{number}")).collect();
        assert_eq!(
            values, expected,
            "{kind} history must retain the latest sixteen values"
        );
    }
    assert_eq!(doc["work_item"], "WI-17");
    assert_eq!(doc["topic"], "topic-17");
}

#[test]
fn set_needs_a_field_dry_run_writes_nothing_and_a_closed_change_is_refused() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    assert_eq!(set(&fx.path, &id, &[], 2)["error"]["code"], "usage");
    let planned = set(&fx.path, &id, &["--wi", "WI-9", "--dry-run"], 0);
    assert_eq!(planned["outcome"], "planned", "{planned}");
    assert_eq!(
        planned["data"]["items"][0]["changes"][0]["work_item"],
        "WI-9"
    );
    assert_eq!(shown(&fx.path, &id)["work_item"], Value::Null);
    let done = set(&fx.path, &id, &["--wi", "WI-9"], 0);
    assert_eq!(done["outcome"], "done");
    assert_eq!(done["writes"], json!(["local-ref"]));
    let same = set(&fx.path, &id, &["--wi", "WI-9"], 0);
    assert_eq!(same["outcome"], "ok", "{same}");
    change(&fx.path, &["abandon", &id], 0);
    let refused = set(&fx.path, &id, &["--topic", "x"], 1);
    assert!(refused["error"]["code"].is_string(), "{refused}");
}

#[test]
fn list_filters_by_work_item_topic_and_label() {
    let fx = fixture();
    let a = started(&fx.path, &["--wi", "WI-1", "--topic", "alpha"]);
    let b = started(&fx.path, &["--wi", "WI-2", "--topic", "alpha"]);
    let c = started(&fx.path, &["--wi", ISSUE]);
    let ids = |args: &[&str]| -> Vec<String> {
        let mut all = vec!["list"];
        all.extend_from_slice(args);
        let mut ids: Vec<String> = change(&fx.path, &all, 0)["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_owned())
            .collect();
        ids.sort();
        ids
    };
    let id = |doc: &Value| doc["change"]["id"].as_str().unwrap().to_owned();
    let sorted = |mut v: Vec<String>| {
        v.sort();
        v
    };
    assert_eq!(ids(&[]).len(), 3);
    assert_eq!(ids(&["--topic", "alpha"]), sorted(vec![id(&a), id(&b)]));
    assert_eq!(ids(&["--wi", "WI-2"]), vec![id(&b)]);
    assert_eq!(ids(&["--wi", ISSUE]), vec![id(&c)]);
    assert_eq!(ids(&["--wi", "WI-1", "--topic", "alpha"]), vec![id(&a)]);
    assert_eq!(
        ids(&["--wi", "WI-1", "--topic", "beta"]),
        Vec::<String>::new()
    );
    assert_eq!(
        change(&fx.path, &["list", "--wi", "bad"], 2)["error"]["code"],
        "bad-work-item"
    );
    assert_eq!(
        change(&fx.path, &["list", "--topic", "Bad"], 2)["error"]["code"],
        "bad-topic"
    );
}

fn status_row(repo: &Path, id: &str) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env("STW_AGENT", "owner")
        .env_remove("STW_MODEL")
        .args([
            "status",
            "--root",
            repo.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    doc["data"]["repos"][0]["changes"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
        .clone()
}

#[test]
fn status_and_review_status_carry_the_fields() {
    let fx = fixture();
    let started = started(&fx.path, &["--wi", "WI-7", "--topic", "big-plan"]);
    let id = started["change"]["id"].as_str().unwrap().to_owned();
    let ws = Path::new(started["change"]["worktree"].as_str().unwrap());
    commit(ws, "f", "f\n", &format!("Add f\n\nStw-Id: {id}"));
    change(ws, &["save", &id], 0);
    let row = status_row(&fx.path, &id);
    assert_eq!(row["work_item"], "WI-7", "{row}");
    assert_eq!(row["topic"], "big-plan");
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env_remove("STW_MODEL")
        .args(["review", "start", &id, "--as", "terra-1", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env_remove("STW_MODEL")
        .args(["review", "status", &id, "--as", "terra-1", "--json"])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    let subject = &doc["data"]["items"][0];
    assert_eq!(subject["work_item"], "WI-7", "{doc}");
    assert_eq!(subject["topic"], "big-plan");
    let text = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["status", "--root", fx.path.to_str().unwrap(), "--offline"])
        .output()
        .unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("WI-7") && text.contains("big-plan"), "{text}");
    change(&fx.path, &["set", &id, "--wi", "", "--topic", ""], 0);
    let row = status_row(&fx.path, &id);
    assert_eq!(
        (&row["work_item"], &row["topic"]),
        (&Value::Null, &Value::Null)
    );
}

#[test]
fn leading_zeros_of_a_work_item_are_removed_when_it_is_recorded() {
    let fx = fixture();
    let first = started(&fx.path, &["--wi", "WI-0007"]);
    assert_eq!(first["change"]["work_item"], "WI-7", "{first}");
    let id = first["change"]["id"].as_str().unwrap();
    for same in ["WI-7", "WI-007"] {
        assert_eq!(
            set(&fx.path, id, &["--wi", same], 0)["outcome"],
            "ok",
            "{same}"
        );
        let listed = change(&fx.path, &["list", "--wi", same], 0);
        assert_eq!(
            listed["data"]["items"].as_array().unwrap().len(),
            1,
            "{same}: {listed}"
        );
    }
    // zeros only stay one zero, and zeros inside a number stay
    for (typed, stored) in [("WI-000", "WI-0"), ("WI-0", "WI-0"), ("WI-0100", "WI-100")] {
        set(&fx.path, id, &["--wi", typed], 0);
        assert_eq!(shown(&fx.path, id)["work_item"], stored, "{typed}");
    }
}

#[test]
fn a_work_item_recorded_with_leading_zeros_reads_and_filters_like_the_short_form() {
    let fx = fixture();
    let first = started(&fx.path, &["--wi", "WI-7"]);
    let id = first["change"]["id"].as_str().unwrap();
    // a record as an earlier stw wrote it
    let name = format!("refs/stw/changes/{id}/meta");
    let old = git(&fx.path, &["cat-file", "blob", &name]).replace("\"WI-7\"", "\"WI-0007\"");
    assert!(old.contains("WI-0007"), "{old}");
    std::fs::write(fx.path.join("old-record"), old).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", "old-record"]);
    git(&fx.path, &["update-ref", &name, blob.trim()]);
    assert_eq!(shown(&fx.path, id)["work_item"], "WI-7");
    assert_eq!(set(&fx.path, id, &["--wi", "WI-7"], 0)["outcome"], "ok");
    let listed = change(&fx.path, &["list", "--wi", "WI-7"], 0);
    assert_eq!(
        listed["data"]["items"].as_array().unwrap().len(),
        1,
        "{listed}"
    );
}

/// A record can come from elsewhere or from an older version, so no text output trusts its values.
#[test]
fn stored_values_are_escaped_in_every_text_output() {
    let fx = fixture();
    let started = started(&fx.path, &[]);
    let id = started["change"]["id"].as_str().unwrap().to_owned();
    let meta = format!("refs/stw/changes/{id}/meta");
    let mut record: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta])).unwrap();
    let facts = record["facts"].as_array_mut().unwrap();
    facts.push(json!({"k":"wi","v":"WI-1\u{1b}\u{202e}"}));
    facts.push(json!({"k":"topic","v":"odd\u{1b}\u{202e}"}));
    let file = fx.path.join("record.json");
    std::fs::write(&file, serde_json::to_vec(&record).unwrap()).unwrap();
    let state = fx.path.parent().unwrap().join("watch-state-escape");
    let watch = || {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env_remove("STW_AGENT")
            .env_remove("STW_MODEL")
            .args(["watch", "--changes", "--once", "--human", "--state-dir"])
            .arg(&state)
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    watch();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &meta, &blob]);

    let safe = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_AGENT", "owner")
            .env_remove("STW_MODEL")
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("odd"), "{args:?}: {text:?}");
        assert!(!text.contains(['\u{1b}', '\u{202e}']), "{args:?}: {text:?}");
        text
    };
    safe(&["change", "list"]);
    safe(&["change", "show", &id]);
    // escaped exactly once
    let events = watch();
    for change in [
        r" old= new=odd\u{1b}\u{202e}",
        r" old= new=WI-1\u{1b}\u{202e}",
    ] {
        assert!(events.contains(change), "{events}");
    }
    let status = safe(&["status", "--root", fx.path.to_str().unwrap(), "--offline"]);
    let parts = r" · WI-1\u{1b}\u{202e} · topic odd\u{1b}\u{202e}";
    assert!(status.contains(parts), "{status}");
    safe(&["review", "status", &id]);
    safe(&["change", "set", &id, "--wi", "WI-2"]);
}

fn names(doc: &Value) -> Vec<&str> {
    let history = doc["history"].as_array().unwrap();
    let facts = history.iter().filter(|fact| fact["kind"] == "name");
    facts.map(|fact| fact["value"].as_str().unwrap()).collect()
}

#[test]
fn set_renames_a_change_and_every_view_shows_the_new_name() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "f\n", "Add f");
    change(&ws, &["save", &id], 0);
    let review = |args: &[&str]| -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env_remove("STW_MODEL")
            .arg("review")
            .args(args)
            .args(["--as", "terra-1", "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    };
    review(&["start", &id]);
    let subject = |name: &str| {
        let doc = review(&["status", &id]);
        let mut subject = doc["data"]["items"][0].clone();
        assert_eq!(subject["title"], name, "{doc}");
        let fields = subject.as_object_mut().unwrap();
        fields.remove("title");
        fields.remove("history");
        fields.remove("updated");
        subject
    };
    let reviewed = subject("work");
    let before = shown(&fx.path, &id);

    let done = set(&fx.path, &id, &["--name", "  Rename me  "], 0);
    assert_eq!(
        (&done["outcome"], &done["writes"]),
        (&json!("done"), &json!(["local-ref"]))
    );
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["title"], "Rename me",
        "{done}"
    );

    let after = shown(&fx.path, &id);
    assert_eq!(after["title"], "Rename me");
    for key in [
        "head",
        "base",
        "predecessors",
        "status",
        "published",
        "unsaved_head",
    ] {
        assert_eq!(after[key], before[key], "{key}");
    }
    assert_eq!(names(&after), ["work", "Rename me"]);
    // The title history has the same provenance keys as the other fields.
    let fact = after["history"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|f| f["kind"] == "name")
        .unwrap();
    let mut keys: Vec<&String> = fact.as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["at", "by", "kind", "value"]);
    assert_eq!(
        change(&fx.path, &["list"], 0)["data"]["items"][0]["title"],
        "Rename me"
    );
    assert_eq!(status_row(&fx.path, &id)["title"], "Rename me");
    assert_eq!(subject("Rename me"), reviewed, "head, votes and phase stay");
    let text = String::from_utf8(change_cmd(&fx.path, &["show", &id]).stdout).unwrap();
    assert!(text.contains("name            Rename me\n"), "{text}");
    assert!(text.contains("earlier name    work\n"), "{text}");
    let text = String::from_utf8(change_cmd(&fx.path, &["list"]).stdout).unwrap();
    assert!(
        text.contains("Rename me") && !text.contains("work\n"),
        "{text}"
    );
}

#[test]
fn set_takes_a_name_with_the_other_fields_in_one_call() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let before = shown(&fx.path, &id);
    let args = ["--name", "two", "--wi", "WI-3", "--topic", "t"];
    let planned = set(&fx.path, &id, &[&args[..], &["--dry-run"]].concat(), 0);
    assert_eq!(
        (
            &planned["outcome"],
            &planned["data"]["items"][0]["changes"][0]["title"]
        ),
        (&json!("planned"), &json!("two"))
    );
    assert_eq!(shown(&fx.path, &id), before);
    let done = set(&fx.path, &id, &args, 0);
    let doc = &done["data"]["items"][0]["changes"][0];
    assert_eq!(
        (&doc["title"], &doc["work_item"], &doc["topic"]),
        (&json!("two"), &json!("WI-3"), &json!("t"))
    );
    assert_eq!(set(&fx.path, &id, &["--name", " two "], 0)["outcome"], "ok");
    let doc = shown(&fx.path, &id);
    assert_eq!(names(&doc), ["work", "two"], "no fact when nothing changes");
    let text = change_cmd(&fx.path, &["set", &id, "--name", "three"]);
    let text = String::from_utf8(text.stdout).unwrap();
    let (line, note) = text.split_once('\n').unwrap();
    assert_eq!(line, format!("set {id} \"three\" [WI-3 · topic t]"));
    assert!(
        note.starts_with("note: stw undo does not take back a rename"),
        "{text}"
    );
}

#[test]
fn set_checks_a_name_as_start_does_and_an_empty_one_removes_nothing() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let before = shown(&fx.path, &id);
    let long = "x".repeat(10_000);
    for (value, code) in [
        ("", "name-required"),
        ("   ", "name-required"),
        ("\u{200b}\u{202e}", "name-required"),
        ("a\nb", "bad-name"),
        ("a\u{1b}b", "bad-name"),
        (long.as_str(), "bad-name"),
    ] {
        let value = format!("--name={value}");
        let refused = set(&fx.path, &id, &[&value, "--topic", "t"], 2);
        assert_eq!(refused["error"]["code"], code, "{value:?}: {refused}");
        let started = change(&fx.path, &["start", &value, "--dry-run"], 2);
        assert_eq!(started["error"]["message"], refused["error"]["message"]);
        assert!(
            refused["error"]["next"]
                .to_string()
                .contains("stw change set"),
            "{refused}"
        );
    }
    assert_eq!(
        shown(&fx.path, &id),
        before,
        "nothing is written, the topic neither"
    );
}

#[test]
fn set_refuses_to_rename_a_closed_change() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    change(&fx.path, &["abandon", &id], 0);
    let refused = set(&fx.path, &id, &["--name", "late"], 1);
    assert_eq!(refused["error"]["code"], "change-closed", "{refused}");
    assert_eq!(shown(&fx.path, &id)["title"], "work");
}

#[test]
fn a_name_keeps_the_latest_sixteen_values_and_earlier_ones_are_escaped() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let odd = change_cmd(&fx.path, &["set", &id, "--name", "odd\u{202e}"]);
    let said = String::from_utf8(odd.stdout).unwrap();
    assert!(said.contains(r#""odd\u{202e}""#), "{said}");
    assert!(!said.contains('\u{202e}'), "{said}");
    set(&fx.path, &id, &["--name", "new"], 0);
    let text = String::from_utf8(change_cmd(&fx.path, &["show", &id]).stdout).unwrap();
    assert!(text.contains(r"earlier name    odd\u{202e}"), "{text}");
    assert!(
        !text.contains("earlier name    new"),
        "the name is not an earlier one: {text}"
    );
    assert!(!text.contains('\u{202e}'), "{text}");
    for number in 1..=17 {
        set(&fx.path, &id, &["--name", &format!("n{number}")], 0);
    }
    let doc = shown(&fx.path, &id);
    let expected: Vec<String> = (2..=17).map(|number| format!("n{number}")).collect();
    assert_eq!(names(&doc), expected);
}

#[test]
fn undo_right_after_a_rename_names_the_older_operation_it_takes_and_keeps_the_name() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "f\n", "Add f");
    commit(&ws, "g", "g\n", "Add g");
    let head = git(&ws, &["rev-parse", "HEAD"]);
    set(&ws, &id, &["--name", "renamed"], 0);
    let undo = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&ws)
            .env_remove("STW_MODEL")
            .arg("undo")
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let planned = undo(&["--dry-run"]);
    assert!(
        planned.contains("would undo commit-") && planned.contains("(commit, "),
        "{planned}"
    );
    assert!(!planned.contains("name"), "{planned}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    let done = undo(&[]);
    assert!(done.contains("(commit, "), "{done}");
    assert_ne!(git(&ws, &["rev-parse", "HEAD"]), head, "{done}");
    assert_eq!(shown(&fx.path, &id)["title"], "renamed", "{done}");
}
