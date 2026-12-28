//! The Postponed state (D-20261223-168): set and ended by `change set`, shown everywhere, and refusing work.
use std::path::{Path, PathBuf};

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
        .map(|line| {
            let mut report: Value = serde_json::from_str(line).unwrap();
            assert_eq!(report["schema_version"], 5, "{line}");
            assert_eq!(report["command"], "watch", "{line}");
            assert_eq!(report["outcome"], "listed", "{line}");
            report["data"].take()
        })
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
    change(repo, &["show", id], 0)["data"]["change"].clone()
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
        doc["postponed"]["since"].as_str().unwrap() > "2023-11-14T22:13:20Z",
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
        "ok"
    );
    // a new reason keeps the start of the state
    let changed = set(&fx.path, &id, &["--postponed", "other"], 0);
    assert_eq!(
        doc["postponed"]["since"],
        changed["data"]["items"][0]["changes"][0]["postponed"]["since"]
    );

    let done = set(&fx.path, &id, &["--no-postponed"], 0);
    assert_eq!(
        (
            &done["outcome"],
            &done["data"]["items"][0]["changes"][0]["postponed"]
        ),
        (&json!("done"), &Value::Null)
    );
    assert_eq!(set(&fx.path, &id, &["--no-postponed"], 0)["outcome"], "ok");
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
            refused["error"]["next"].to_string().contains("--postponed"),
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
        listed["data"]["items"]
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
    assert_eq!(change(&ws, &["save"], 0)["outcome"], "ok");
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
            refused["error"]["next"]
                .to_string()
                .contains("--no-postponed"),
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
        status["data"]["items"][0]["postponed"]["reason"], "later",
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
    let since = set(&fx.path, &id, &["--postponed", "later"], 0)["data"]["items"][0]["changes"][0]
        ["postponed"]["since"]
        .clone();
    assert_eq!(shown(&fx.path, &id)["postponed"]["since"], since);
    let (events, _) = watched(&fx.path, &dir);
    let started = events[0]["details"]["detail"]["since"].as_i64().unwrap();
    assert_eq!(
        serde_json::to_value(stw_model::Time::from_seconds(started).unwrap()).unwrap(),
        since
    );
    assert_eq!(
        events[0]["details"]["detail"],
        json!({"postponed": true, "reason": "later", "since": started})
    );
    assert_eq!(watched(&fx.path, &dir).1, 0);
    set(&fx.path, &id, &["--no-postponed"], 0);
    // whoever says so is named
    let named = plain_json(&fx.path, &["change", "set", &id, "--postponed", "again"], 0);
    assert_eq!(
        named["data"]["items"][0]["changes"][0]["postponed"]["by"], "author-1",
        "{named}"
    );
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

/// `stw` outside `change` as another agent, expecting the exit code.
fn as_agent(repo: &Path, agent: &str, args: &[&str], exit: i32) -> Value {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env("STW_AGENT", agent)
        .env_remove("STW_MODEL")
        .stdin(std::process::Stdio::null())
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// A saved change with one owned commit and a CLEAR.
fn cleared(repo: &Path) -> (String, PathBuf, String) {
    let (id, ws) = start(repo);
    commit(&ws, "f", "f\n", &format!("Add f\n\nStw-Id: {id}"));
    change(&ws, &["save"], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    as_agent(repo, "author-1", &["review", "start", &id], 0);
    let why = repo.join("why.txt");
    std::fs::write(&why, "Checked the head.").unwrap();
    let post = [
        "review",
        "post",
        "--head",
        &head,
        "--vote",
        "Code-Review=+2",
        "--body-file",
        why.to_str().unwrap(),
    ];
    as_agent(repo, "rev-1", &post, 0);
    (id, ws, head)
}

/// The item of `stw status` and the whole text of the command.
fn status(repo: &Path, id: &str) -> (Value, String) {
    let root = repo.to_str().unwrap();
    let args = ["status", "--root", root, "--offline"];
    let doc = as_agent(repo, "author-1", &args, 0);
    let item = doc["data"]["repos"][0]["changes"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap()
        .clone();
    (item, String::from_utf8(plain(repo, &args).stdout).unwrap())
}

fn inbox_kinds(repo: &Path) -> String {
    as_agent(repo, "author-1", &["review", "inbox"], 0).to_string()
}

#[test]
fn a_cleared_postponed_change_is_not_announced_as_ready() {
    let fx = fixture();
    let (id, ws, _) = cleared(&fx.path);
    assert_eq!(status(&fx.path, &id).0["phase"], "ready-to-land");
    assert!(inbox_kinds(&fx.path).contains("ready-to-land"));
    let (_, other_ws) = start(&fx.path);
    set(&fx.path, &id, &["--postponed", "later"], 0);
    let next = format!("stw change set {id} --no-postponed");

    let (item, text) = status(&fx.path, &id);
    assert_eq!(item["phase"], "blocked", "{item}");
    assert_eq!(item["blocker"]["code"], "postponed", "{item}");
    let reason = item["blocker"]["message"].as_str().unwrap();
    assert!(reason.contains("is postponed: later"), "{item}");
    assert_eq!(item["blocker"]["next"], next, "{item}");
    assert_eq!(item["workflow"]["next_action"], "postponed", "{item}");
    // counted and marked apart from the open ones, as `change list` does
    assert!(text.contains("Open Changes: 1, 1 postponed\n"), "{text}");
    assert!(text.contains("not-requested: 1\n"), "{text}");
    assert!(!text.contains("blocked: 1"), "{text}");
    let line = text.lines().find(|line| line.contains(&id[..6])).unwrap();
    assert!(line.contains(" · postponed: later"), "{text}");
    assert!(line.contains("land blocked: postponed"), "{text}");
    // a resting change asks for no action
    let needs = text.split("Repositories (").next().unwrap();
    assert!(!needs.contains("blocked"), "{text}");

    let doc = plain_json(&fx.path, &["review", "status", &id], 0);
    let row = &doc["data"]["items"][0];
    assert_eq!(row["phase"], "blocked", "{doc}");
    assert_eq!(row["workflow"]["next_action"], "postponed", "{doc}");
    assert_eq!(row["blocker"]["code"], "postponed", "{doc}");
    assert_eq!(row["blocker"]["next"], next, "{doc}");
    assert!(
        row["blocker"]["message"]
            .as_str()
            .unwrap()
            .contains("later"),
        "{doc}"
    );
    let said = String::from_utf8(plain(&fx.path, &["review", "status", &id]).stdout).unwrap();
    assert!(said.contains(" · postponed: later"), "{said}");

    let check = plain_json(&ws, &["review", "check", &id], 1);
    assert_eq!(check["code"], "postponed", "{check}");
    assert!(check["message"].to_string().contains(&next), "{check}");
    assert!(!inbox_kinds(&fx.path).contains("ready-to-land"));
    let publish = change(&fx.path, &["publish", &id], 1);
    assert_eq!(publish["error"]["code"], "postponed", "{publish}");
    let land = change(&fx.path, &["land", &id, "--into", "main"], 1);
    assert_eq!(land["error"]["code"], "postponed", "{land}");
    drop(other_ws);

    set(&fx.path, &id, &["--no-postponed"], 0);
    assert_eq!(status(&fx.path, &id).0["phase"], "ready-to-land");
    plain_json(&ws, &["review", "check", &id], 0);
}

#[test]
fn prepare_a_new_base_and_absorb_are_refused() {
    let fx = fixture();
    let (id, ws, head) = cleared(&fx.path);
    let target = git(&fx.path, &["rev-parse", "main"]);
    set(&fx.path, &id, &["--postponed", "later"], 0);
    let prepare = change(
        &fx.path,
        &[
            "prepare",
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            &head,
            "--expect-target",
            &target,
        ],
        1,
    );
    assert_eq!(prepare["error"]["code"], "postponed", "{prepare}");
    // no new commit: the new base alone is work too
    let base = change(&ws, &["save", "--base", &target], 1);
    assert_eq!(base["error"]["code"], "postponed", "{base}");
    std::fs::write(ws.join("f"), "g\n").unwrap();
    git(&ws, &["add", "f"]);
    // a plan writes nothing and stays
    change(&ws, &["absorb"], 0);
    let sum = "a".repeat(64);
    let absorb = change(&ws, &["absorb", "--apply", "--plan-sum", &sum], 1);
    assert_eq!(absorb["error"]["code"], "postponed", "{absorb}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn since_is_the_start_and_an_agent_name_of_another_clone_is_checked() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    plain_json(&fx.path, &["change", "set", &id, "--postponed", "first"], 0);
    let since = shown(&fx.path, &id)["postponed"]["since"].clone();
    // the facts carry whole seconds
    std::thread::sleep(std::time::Duration::from_millis(1100));
    plain_json(
        &fx.path,
        &["change", "set", &id, "--postponed", "second"],
        0,
    );
    let doc = shown(&fx.path, &id)["postponed"].clone();
    assert_eq!((&doc["reason"], &doc["since"]), (&json!("second"), &since));
    assert_eq!(doc["by"], "author-1", "{doc}");

    let meta = format!("refs/stw/changes/{id}/meta");
    let mut record: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta])).unwrap();
    for fact in record["facts"].as_array_mut().unwrap() {
        if fact["k"] == "postponed" {
            fact["by"] = json!("Upper Case\u{1b}");
        }
    }
    let file = fx.path.join(".git/hostile-meta.json");
    std::fs::write(&file, record.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &meta, &blob]);
    assert_eq!(shown(&fx.path, &id)["postponed"]["by"], Value::Null);
}

#[test]
fn a_watch_state_from_before_the_field_gives_no_event() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let dir = fx
        .path
        .parent()
        .unwrap()
        .join("watch-state-before-postponed");
    watched(&fx.path, &dir);
    let mut stripped = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let Ok(mut state) = std::fs::read_to_string(&path) else {
            continue;
        };
        while let Some(at) = state.find("|postponed:") {
            let end = at + state[at..].find("|labels:").unwrap();
            state.replace_range(at..end, "");
            stripped += 1;
        }
        std::fs::write(&path, state).unwrap();
    }
    assert!(stripped > 0, "no state to make old");
    set(&fx.path, &id, &["--postponed", "later"], 0);
    assert_eq!(watched(&fx.path, &dir).0, Vec::<Value>::new());
}

/// The attention reasons that come from open Changes.
fn change_reasons(doc: &Value) -> Vec<&str> {
    const OURS: [&str; 6] = [
        "unsaved",
        "changes-requested",
        "awaiting-clear",
        "ready-to-land",
        "blocked",
        "change-unknown",
    ];
    doc["data"]["repos"][0]["attention"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .filter(|reason| OURS.contains(reason))
        .collect()
}

#[test]
fn a_postponed_change_asks_for_nothing_in_any_phase() {
    let fx = fixture();
    // one change per phase that the commands can reach
    let saved = |file: &str| {
        let (id, ws) = start(&fx.path);
        commit(&ws, file, "1\n", &format!("Add {file}\n\nStw-Id: {id}"));
        change(&ws, &["save"], 0);
        let head = git(&ws, &["rev-parse", "HEAD"]);
        (id, ws, head)
    };
    let requested = |file: &str, vote: Option<&str>| {
        let (id, ws, head) = saved(file);
        as_agent(&fx.path, "author-1", &["review", "start", &id], 0);
        if let Some(vote) = vote {
            let why = fx.path.join(format!("why-{file}.txt"));
            std::fs::write(&why, "Checked the head.").unwrap();
            let post = [
                "review",
                "post",
                "--head",
                &head,
                "--vote",
                vote,
                "--body-file",
                why.to_str().unwrap(),
            ];
            as_agent(&fx.path, "rev-1", &post, 0);
        }
        (id, ws)
    };
    let not_requested = saved("a").0;
    let draft = saved("b").0;
    as_agent(
        &fx.path,
        "author-1",
        &["review", "start", &draft, "--wip"],
        0,
    );
    let waiting = requested("c", None).0;
    let findings = requested("d", Some("Code-Review=-1")).0;
    let half = requested("e", Some("Code-Review=+1")).0;
    let ready = requested("f", Some("Code-Review=+2")).0;
    let (blocked, blocked_ws) = requested("g", Some("Code-Review=+2"));
    commit(
        &blocked_ws,
        "g2",
        "2\n",
        &format!("More\n\nStw-Id: {blocked}"),
    );
    let states = [
        (&not_requested, "not-requested"),
        (&draft, "draft"),
        (&waiting, "awaiting-review"),
        (&findings, "changes-requested"),
        (&half, "awaiting-clear"),
        (&ready, "ready-to-land"),
        (&blocked, "blocked"),
    ];
    let root = fx.path.to_str().unwrap();
    let status = || {
        as_agent(
            &fx.path,
            "author-1",
            &["status", "--root", root, "--offline"],
            0,
        )
    };
    let inbox =
        |agent: &str| as_agent(&fx.path, agent, &["review", "inbox", "--all"], 0)["data"].clone();
    let items = |doc: &Value| {
        doc["data"]["repos"][0]["changes"]["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let before = status();
    let list = change(&fx.path, &["list"], 0);
    let status_rows = as_agent(&fx.path, "author-1", &["review", "status", "--all"], 0);
    for (id, phase) in states {
        let detail = shown(&fx.path, id);
        for report in [&list, &status_rows] {
            let item = report["data"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == *id)
                .unwrap();
            assert_eq!(item["phase"], phase, "{item}");
            assert_eq!(item["blocker"], detail["blocker"], "{item}");
        }
        assert_eq!(detail["phase"], phase, "{detail}");
        let item = items(&before).into_iter().find(|row| row["id"] == *id);
        assert_eq!(item.unwrap()["phase"], phase);
    }
    assert_eq!(shown(&fx.path, &blocked)["blocker"]["code"], "unsaved");
    assert!(!change_reasons(&before).is_empty(), "{before}");
    let owner = inbox("author-1");
    assert!(
        owner["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["kind"] == "fix-findings" && row["id"] == findings),
        "{owner}"
    );
    let reviewer = inbox("rev-2");
    assert!(
        reviewer["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == waiting),
        "{reviewer}"
    );
    let notices = owner["messages"].as_array().unwrap();
    assert_eq!(notices.len(), 4, "{owner}");
    for id in [&findings, &half, &ready, &blocked] {
        assert!(
            notices
                .iter()
                .any(|m| m["preview"].as_str().unwrap().contains(&id[..4])),
            "{owner}"
        );
    }

    // one that rests is last, whatever it would ask
    set(&fx.path, &ready, &["--postponed", "later"], 0);
    assert_eq!(items(&status()).last().unwrap()["id"], ready.as_str());
    for (id, _) in states {
        set(&fx.path, id, &["--postponed", "later"], 0);
    }
    let after = status();
    assert_eq!(change_reasons(&after), Vec::<&str>::new(), "{after}");
    for item in items(&after) {
        assert_eq!(item["workflow"]["next_action"], "postponed", "{item}");
    }
    // Postponing removes the requests for action. It leaves prior votes in
    // the owner's unread messages until the owner reads them.
    let (author, other) = (inbox("author-1"), inbox("rev-2"));
    assert_eq!(author["items"], json!([]), "{author}");
    assert_eq!(other["items"], json!([]), "{other}");
    assert_eq!(author["messages"], owner["messages"]);
    assert!(other["messages"] == json!([]), "{other}");
    let text = String::from_utf8(plain(&fx.path, &["status", "--root", root, "--offline"]).stdout);
    let text = text.unwrap();
    let line = text
        .lines()
        .find(|line| line.contains(&blocked[..6]))
        .unwrap();
    assert!(line.contains(" · unsaved work"), "{text}");
}
