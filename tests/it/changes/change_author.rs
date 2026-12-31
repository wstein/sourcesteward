//! The author of a Change: recorded at start, never changed by a claim, and only for display.
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

use super::change::{commit, fixture, git};

/// One `stw` call as `agent` with `model` (no `STW_ACTOR` when `None`).
fn stw(repo: &Path, agent: Option<&str>, args: &[&str]) -> Output {
    assert!(repo.is_absolute(), "unconfined");
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .current_dir(repo)
        .stdin(Stdio::null())
        .env_remove("STW_ACTOR")
        .env_remove("STW_MODEL")
        .args(args);
    if let Some(agent) = agent {
        command.env("STW_ACTOR", agent).env("STW_MODEL", "sonnet");
    }
    command.output().unwrap()
}

fn run(repo: &Path, agent: Option<&str>, args: &[&str]) -> Value {
    let mut all = args.to_vec();
    all.push("--json");
    let out = stw(repo, agent, &all);
    assert_eq!(out.status.code(), Some(0), "{args:?} {out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

fn started(repo: &Path, agent: Option<&str>) -> (String, PathBuf) {
    let doc = run(repo, agent, &["change", "start", "--name", "work"]);
    (
        doc["change"]["id"].as_str().unwrap().to_owned(),
        doc["change"]["worktree"].as_str().unwrap().into(),
    )
}

fn shown(repo: &Path, id: &str) -> Value {
    run(repo, None, &["change", "show", id])["data"]["change"].clone()
}

/// The row of the Change in `stw status --json`.
fn row(repo: &Path, id: &str) -> Value {
    let doc = run(repo, None, &["status", "--root", repo.to_str().unwrap()]);
    doc["data"]["repos"][0]["changes"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("{doc}"))
        .clone()
}

fn author() -> Value {
    json!({"actor": "author-1", "model": "sonnet"})
}

fn meta_ref(id: &str) -> String {
    format!("refs/stw/changes/{id}/meta")
}

fn meta(repo: &Path, id: &str) -> Value {
    serde_json::from_str(&git(repo, &["cat-file", "blob", &meta_ref(id)])).unwrap()
}

/// The record as an older stw wrote it: without an author fact.
fn forget_author(repo: &Path, id: &str) -> String {
    let mut record = meta(repo, id);
    record["facts"]
        .as_array_mut()
        .unwrap()
        .retain(|fact| fact["k"] != "author");
    let file = repo.join(".git/old-meta.json");
    std::fs::write(&file, record.to_string()).unwrap();
    let blob = git(repo, &["hash-object", "-w", file.to_str().unwrap()]);
    git(repo, &["update-ref", &meta_ref(id), &blob]);
    blob
}

#[test]
fn start_records_the_author_and_show_status_and_list_name_it() {
    let fx = fixture();
    let (id, _) = started(&fx.path, Some("author-1"));
    assert_eq!(shown(&fx.path, &id)["author"]["value"], author());
    assert_eq!(row(&fx.path, &id)["author"]["value"], author());
    let listed = run(&fx.path, None, &["change", "list"]);
    assert_eq!(
        listed["data"]["items"][0]["author"]["value"],
        author(),
        "{listed}"
    );
    let text = String::from_utf8(stw(&fx.path, None, &["change", "show", &id]).stdout).unwrap();
    assert!(
        text.contains("  author          author-1 (sonnet)\n"),
        "{text}"
    );
}

#[test]
fn no_take_release_review_abandon_or_reopen_changes_the_author() {
    let fx = fixture();
    let (id, ws) = started(&fx.path, Some("author-1"));
    commit(&ws, "notes.txt", "one\n", &format!("Work\n\nStw-Id: {id}"));
    run(&fx.path, Some("author-1"), &["change", "save", &id]);
    run(&fx.path, Some("author-2"), &["claim", &id, "--steal"]);
    assert_eq!(shown(&fx.path, &id)["author"]["value"], author(), "steal");
    run(&fx.path, Some("author-2"), &["claim", &id, "--release"]);
    assert_eq!(shown(&fx.path, &id)["author"]["value"], author(), "release");
    run(&fx.path, Some("author-3"), &["claim", &id]);
    run(
        &fx.path,
        Some("author-3"),
        &["review", "start", &id, "--reviewer", "rev-1"],
    );
    assert_eq!(row(&fx.path, &id)["author"]["value"], author(), "review");
    run(&fx.path, Some("author-1"), &["change", "abandon", &id]);
    run(&fx.path, Some("author-4"), &["change", "reopen", &id]);
    assert_eq!(shown(&fx.path, &id)["author"]["value"], author(), "reopen");
}

#[test]
fn start_requires_a_named_actor_before_writing_and_checks_the_alias() {
    let fx = fixture();
    let start = || {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
        cmd.current_dir(&fx.path)
            .stdin(Stdio::null())
            .env_remove("STW_ACTOR")
            .env_remove("STW_AGENT")
            .args(["change", "start", "--name", "script", "--json"]);
        cmd
    };
    let refs = git(&fx.path, &["for-each-ref"]);
    for out in [
        start().output().unwrap(),
        start().env("STW_ACTOR", "").output().unwrap(),
        start()
            .env("STW_ACTOR", "alice")
            .env("STW_AGENT", "bob")
            .output()
            .unwrap(),
    ] {
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("STW_ACTOR")
                || String::from_utf8_lossy(&out.stdout).contains("STW_ACTOR"),
            "{out:?}"
        );
        assert_eq!(git(&fx.path, &["for-each-ref"]), refs);
        assert!(!fx.path.join(".worktrees").exists());
    }
    for (actor, alias, code) in [
        (None, None, "actor-required"),
        (Some("alice"), Some("bob"), "actor-conflict"),
    ] {
        let out = start()
            .arg("--dry-run")
            .envs(actor.map(|name| ("STW_ACTOR", name)))
            .envs(alias.map(|name| ("STW_AGENT", name)))
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["outcome"], "refused");
        assert_eq!(doc["error"]["code"], code);
        assert!(doc["next"][0]["command"]
            .as_str()
            .unwrap()
            .contains(if alias.is_some() {
                "STW_AGENT"
            } else {
                "STW_ACTOR"
            }));
        assert_eq!(doc["writes"], json!([]));
    }
    for same in [false, true] {
        let mut cmd = start();
        if same {
            cmd.env("STW_ACTOR", "script");
        }
        let out = cmd.env("STW_AGENT", "script").output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["change"]["author"]["actor"], "script");
        assert_eq!(doc["change"]["claim"]["agent"], "script");
        let warning = String::from_utf8(out.stderr).unwrap();
        assert_eq!(warning.lines().count(), 1);
        assert!(warning.contains("STW_AGENT") && warning.contains("STW_ACTOR"));
    }
}

#[test]
fn an_old_record_has_no_author_whatever_its_claim_says_and_nothing_is_written() {
    let fx = fixture();
    let (id, ws) = started(&fx.path, Some("author-1"));
    commit(&ws, "notes.txt", "one\n", &format!("Work\n\nStw-Id: {id}"));
    run(&fx.path, Some("author-1"), &["change", "save", &id]);
    let old = forget_author(&fx.path, &id);
    let unknown = |when: &str| {
        assert_eq!(
            shown(&fx.path, &id)["author"],
            serde_json::json!({"state":"unknown","reason":"not-recorded"}),
            "{when}"
        );
        assert_eq!(row(&fx.path, &id)["author"]["state"], "unknown", "{when}");
    };
    unknown("author claim");
    run(&fx.path, Some("author-2"), &["claim", &id, "--steal"]);
    unknown("after --steal");
    assert_eq!(row(&fx.path, &id)["workflow"]["owner"], "author-2");
    run(&fx.path, Some("author-2"), &["claim", &id, "--release"]);
    run(&fx.path, Some("author-3"), &["claim", &id]);
    unknown("after release and a new claim");
    run(
        &fx.path,
        Some("author-3"),
        &["review", "start", &id, "--reviewer", "rev-1"],
    );
    unknown("work owner");
    assert_eq!(git(&fx.path, &["rev-parse", &meta_ref(&id)]), old);
}

#[test]
fn the_claim_names_who_held_it_before() {
    let fx = fixture();
    let (id, _) = started(&fx.path, Some("author-1"));
    assert!(row(&fx.path, &id)["claim"].get("previous").is_none());
    run(&fx.path, Some("author-2"), &["claim", &id, "--steal"]);
    let previous = serde_json::from_str::<Value>(&git(
        &fx.path,
        &["show", &format!("refs/stw/claim/changes/{id}")],
    ))
    .unwrap()["previous"]
        .clone();
    assert_eq!(row(&fx.path, &id)["claim"]["actor"], "author-2");
    assert_eq!(previous["agent"], "author-1", "{previous}");
    assert!(previous["created"].is_string(), "{previous}");
}

/// Store `value` as `key` of the author fact, as a record from another clone could.
fn forge_author(repo: &Path, id: &str, key: &str, value: &str) {
    let mut record = meta(repo, id);
    for fact in record["facts"].as_array_mut().unwrap() {
        if fact["k"] == "author" {
            fact[key] = json!(value);
        }
    }
    let file = repo.join(".git/hostile-meta.json");
    std::fs::write(&file, record.to_string()).unwrap();
    let blob = git(repo, &["hash-object", "-w", file.to_str().unwrap()]);
    git(repo, &["update-ref", &meta_ref(id), &blob]);
}

#[test]
fn a_stored_name_that_start_would_refuse_is_unknown() {
    let fx = fixture();
    let (id, _) = started(&fx.path, Some("author-1"));
    for name in [
        "a\u{1b}[31m\u{202e}b".to_owned(),
        "a".repeat(41),
        "Upper Case".to_owned(),
    ] {
        forge_author(&fx.path, &id, "v", &name);
        assert_eq!(
            shown(&fx.path, &id)["author"],
            serde_json::json!({"state":"unknown","reason":"not-recorded"}),
            "{name:?}"
        );
        assert_eq!(row(&fx.path, &id)["author"]["state"], "unknown", "{name:?}");
        let text = String::from_utf8(stw(&fx.path, None, &["change", "show", &id]).stdout).unwrap();
        assert!(
            !text.contains(&name) && !text.contains('\u{1b}') && !text.contains('\u{202e}'),
            "{text:?}"
        );
    }
}

#[test]
fn a_stored_model_that_start_would_refuse_is_left_out() {
    let fx = fixture();
    let (id, _) = started(&fx.path, Some("author-1"));
    for model in ["m".repeat(81), "a\u{1b}b".to_owned(), " padded".to_owned()] {
        forge_author(&fx.path, &id, "model", &model);
        assert_eq!(
            shown(&fx.path, &id)["author"]["value"],
            json!({"actor": "author-1", "model": null}),
            "{model:?}"
        );
    }
}

#[test]
fn show_names_the_earlier_name_and_the_author() {
    let fx = fixture();
    let (id, _) = started(&fx.path, Some("author-1"));
    run(
        &fx.path,
        Some("author-1"),
        &["change", "set", &id, "--name", "renamed"],
    );
    let text = String::from_utf8(stw(&fx.path, None, &["change", "show", &id]).stdout).unwrap();
    assert!(
        text.contains(
            "  name            renamed\n  earlier name    work\n  author          author-1 (sonnet)\n"
        ),
        "{text}"
    );
}

fn facts_of<'a>(meta: &'a Value, kind: &'a str) -> impl DoubleEndedIterator<Item = &'a Value> {
    meta["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(move |fact| fact["k"] == kind)
}

#[test]
fn the_first_patch_set_has_no_invented_operation() {
    let fx = fixture();
    let (id, ws) = started(&fx.path, Some("author-1"));
    super::change::gcommit(&ws, "a", "work\n", &format!("work\n\nStw-Id: {id}"));
    run(&fx.path, Some("author-1"), &["change", "save", &id]);
    let first = meta(&fx.path, &id);
    let edge = facts_of(&first, "edge").next().unwrap();
    assert_eq!(edge["command"], "save", "{edge}");
    assert!(edge.get("operation").is_none(), "{edge}");
}

#[test]
fn a_history_fact_names_the_caller_of_that_write_only() {
    let fx = fixture();
    let doc = run(
        &fx.path,
        Some("starter"),
        &[
            "change", "start", "--name", "work", "--wi", "WI-142", "--topic", "one",
        ],
    );
    let id = doc["change"]["id"].as_str().unwrap();
    let before = meta(&fx.path, id);
    for kind in ["name", "status", "wi", "topic", "target", "follows"] {
        let fact = facts_of(&before, kind)
            .next()
            .unwrap_or_else(|| panic!("{kind}: {before}"));
        assert_eq!(fact["by"], "starter", "{kind}: {fact}");
    }
    run(
        &fx.path,
        Some("editor"),
        &["change", "set", id, "--topic", "two"],
    );
    run(&fx.path, None, &["change", "set", id, "--topic", "three"]);
    let after = meta(&fx.path, id);
    let history: Vec<_> = facts_of(&after, "topic").collect();
    assert_eq!(history[0]["by"], "starter");
    assert_eq!(history[1]["by"], "editor");
    assert!(history[2].get("by").is_none(), "{after}");
}

#[test]
fn saving_a_patch_set_records_its_own_caller() {
    let fx = fixture();
    let (id, ws) = started(&fx.path, Some("starter"));
    run(&fx.path, Some("starter"), &["claim", &id, "--release"]);
    for (n, agent) in [(1, Some("saver")), (2, None)] {
        super::change::gcommit(
            &ws,
            "a",
            &format!("{n}\n"),
            &format!("work {n}\n\nStw-Id: {id}"),
        );
        run(&fx.path, agent, &["change", "save", &id]);
    }
    let record = meta(&fx.path, &id);
    let edges: Vec<_> = facts_of(&record, "edge").collect();
    assert_eq!(edges[0]["by"], "saver", "{record}");
    assert!(edges[1].get("by").is_none(), "{record}");
    let op = edges[1]["operation"].as_str().unwrap();
    let log = run(&fx.path, None, &["oplog", "operations"]);
    assert!(log.to_string().contains(op), "{log}");
}
fn closed_meta(repo: &Path, id: &str) -> Value {
    let name = format!("refs/stw/recovery/{id}/meta");
    serde_json::from_str(&git(repo, &["cat-file", "blob", &name])).unwrap()
}

#[test]
fn the_landing_keeps_the_transition_and_the_checks_that_ran() {
    let fx = super::change_close::repo();
    let before = git(&fx.path, &["rev-parse", "main"]);
    let (id, ws) = started(&fx.path, Some("author-1"));
    let head = super::change::gcommit(&ws, "a", "work\n", &format!("work\n\nStw-Id: {id}"));
    run(&fx.path, Some("author-1"), &["claim", &id, "--release"]);
    run(
        &fx.path,
        Some("lander"),
        &[
            "change",
            "land",
            &id,
            "--check",
            "printf one",
            "--check",
            "printf two",
        ],
    );
    let record = closed_meta(&fx.path, &id);
    let landing = facts_of(&record, "closed").next().unwrap();
    assert_eq!(landing["before"], before, "{landing}");
    assert_eq!(landing["after"], head, "{landing}");
    assert_eq!(landing["by"], "lander", "{landing}");
    assert_eq!(
        landing["checks"],
        json!([
            {"command":"printf one","commit":head,"ok":true},
            {"command":"printf two","commit":head,"ok":true}
        ])
    );
    run(&fx.path, Some("restorer"), &["change", "reopen", &id]);
    let reopened = meta(&fx.path, &id);
    assert_eq!(
        facts_of(&reopened, "restored").next().unwrap()["by"],
        "restorer"
    );
    run(&fx.path, None, &["change", "land", &id, "--check", "false"]);
    let again = closed_meta(&fx.path, &id);
    let closing = facts_of(&again, "closed").next_back().unwrap();
    assert!(closing.get("before").is_none(), "{closing}");
    assert!(closing.get("after").is_none(), "{closing}");
    assert!(closing.get("by").is_none(), "{closing}");
    assert!(closing.get("checks").is_none(), "{closing}");
    assert!(closing.get("review_evidence").is_none(), "{closing}");
    assert_eq!(facts_of(&again, "closed").next(), Some(landing));
}

#[test]
fn an_explicit_review_identity_also_names_the_implicit_save() {
    let fx = fixture();
    let (id, ws) = started(&fx.path, Some("starter"));
    run(&fx.path, Some("starter"), &["claim", &id, "--release"]);
    super::change::gcommit(&ws, "a", "patch\n", &format!("patch\n\nStw-Id: {id}"));
    run(
        &fx.path,
        Some("outer"),
        &[
            "review",
            "start",
            &id,
            "--as",
            "submitter",
            "--reviewer",
            "reviewer-1",
        ],
    );
    let doc = meta(&fx.path, &id);
    let edge = facts_of(&doc, "edge").next().unwrap();
    assert_eq!(edge["command"], "review");
    assert_eq!(edge["by"], "submitter", "{edge}");
    assert!(edge.get("operation").is_none(), "{edge}");
}

#[test]
fn closing_after_a_manual_fast_forward_does_not_claim_the_later_tip() {
    let fx = super::change_close::repo();
    let (id, ws) = started(&fx.path, Some("starter"));
    let head = super::change::gcommit(&ws, "a", "patch\n", &format!("patch\n\nStw-Id: {id}"));
    run(&fx.path, Some("starter"), &["change", "save", &id]);
    run(&fx.path, Some("starter"), &["claim", &id, "--release"]);
    git(&fx.path, &["merge", "--ff-only", &head]);
    let later = super::change::gcommit(&fx.path, "b", "other\n", "other");
    let result = run(
        &fx.path,
        Some("closer"),
        &["change", "land", &id, "--check", "false"],
    );
    let step = &result["data"]["items"][0]["changes"][0];
    assert_eq!(step["before"], step["after"], "{result}");
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), later);
    let doc = closed_meta(&fx.path, &id);
    let closed = facts_of(&doc, "closed").next().unwrap();
    assert!(closed.get("before").is_none(), "{closed}");
    assert!(closed.get("after").is_none(), "{closed}");
    assert_eq!(closed["by"], "closer", "{closed}");
    assert!(closed.get("checks").is_none(), "{closed}");
    assert!(closed.get("review_evidence").is_none(), "{closed}");
}
