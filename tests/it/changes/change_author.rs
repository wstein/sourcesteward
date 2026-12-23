//! The author of a Change: recorded at start, never changed by a claim, and only for display.
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{json, Value};

use super::change::{commit, fixture, git};

/// One `stw` call as `agent` with `model` (no `STW_AGENT` when `None`).
fn stw(repo: &Path, agent: Option<&str>, args: &[&str]) -> Output {
    assert!(repo.is_absolute(), "unconfined");
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .current_dir(repo)
        .stdin(Stdio::null())
        .env_remove("STW_AGENT")
        .env_remove("STW_MODEL")
        .args(args);
    if let Some(agent) = agent {
        command.env("STW_AGENT", agent).env("STW_MODEL", "sonnet");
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
    run(repo, None, &["change", "show", id])["change"].clone()
}

/// The row of the Change in `stw status --json`.
fn row(repo: &Path, id: &str) -> Value {
    let doc = run(repo, None, &["status", "--root", repo.to_str().unwrap()]);
    doc["repos"][0]["open_changes"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("{doc}"))
        .clone()
}

fn author() -> Value {
    json!({"agent": "author-1", "model": "sonnet"})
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
    assert_eq!(shown(&fx.path, &id)["author"], author());
    assert_eq!(row(&fx.path, &id)["author"], author());
    let listed = run(&fx.path, None, &["change", "list"]);
    assert_eq!(listed["changes"][0]["author"], author(), "{listed}");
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
    assert_eq!(shown(&fx.path, &id)["author"], author(), "steal");
    run(&fx.path, Some("author-2"), &["claim", &id, "--release"]);
    assert_eq!(shown(&fx.path, &id)["author"], author(), "release");
    run(&fx.path, Some("author-3"), &["claim", &id]);
    run(
        &fx.path,
        Some("author-3"),
        &["review", "start", &id, "--reviewer", "rev-1"],
    );
    assert_eq!(row(&fx.path, &id)["author"], author(), "review");
    run(&fx.path, Some("author-1"), &["change", "abandon", &id]);
    run(&fx.path, Some("author-4"), &["change", "reopen", &id]);
    assert_eq!(shown(&fx.path, &id)["author"], author(), "reopen");
}

#[test]
fn a_start_without_an_agent_has_no_author_and_none_is_guessed_later() {
    let fx = fixture();
    let (id, _) = started(&fx.path, None);
    assert_eq!(shown(&fx.path, &id)["author"], Value::Null);
    run(&fx.path, Some("author-2"), &["claim", &id]);
    assert_eq!(shown(&fx.path, &id)["author"], Value::Null);
    assert_eq!(row(&fx.path, &id)["author"], Value::Null);
}

#[test]
fn an_old_record_takes_the_author_from_the_claim_and_writes_nothing() {
    let fx = fixture();
    let (id, ws) = started(&fx.path, Some("author-1"));
    commit(&ws, "notes.txt", "one\n", &format!("Work\n\nStw-Id: {id}"));
    run(&fx.path, Some("author-1"), &["change", "save", &id]);
    let old = forget_author(&fx.path, &id);
    assert_eq!(shown(&fx.path, &id)["author"], author(), "claim as author");
    run(
        &fx.path,
        Some("author-1"),
        &["review", "start", &id, "--reviewer", "rev-1"],
    );
    let taken = json!({"agent": "author-1", "model": null});
    assert_eq!(shown(&fx.path, &id)["author"], taken, "work owner");
    assert_eq!(row(&fx.path, &id)["author"], taken, "work owner");
    run(&fx.path, Some("rev-1"), &["claim", &id, "--release"]);
    assert_eq!(shown(&fx.path, &id)["author"], Value::Null, "no claim");
    // a claim from before roles does not say that its holder wrote anything
    let claim = json!({"v": 1, "subject": format!("change:{id}"), "branch": "", "agent": "someone",
        "created": "2026-12-18T10:00:00Z", "session": "", "task": "", "ref": "",
        "epoch": 1_766_052_000, "head_at_claim": git(&ws, &["rev-parse", "HEAD"]), "previous": null});
    let file = fx.path.join(".git/legacy-claim.json");
    std::fs::write(&file, claim.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/claim/changes/{id}"), &blob],
    );
    assert_eq!(row(&fx.path, &id)["claim"]["agent"], "someone");
    assert_eq!(shown(&fx.path, &id)["author"], Value::Null, "no role");
    assert_eq!(git(&fx.path, &["rev-parse", &meta_ref(&id)]), old);
}

#[test]
fn the_claim_names_who_held_it_before() {
    let fx = fixture();
    let (id, _) = started(&fx.path, Some("author-1"));
    assert!(row(&fx.path, &id)["claim"].get("previous").is_none());
    run(&fx.path, Some("author-2"), &["claim", &id, "--steal"]);
    let previous = row(&fx.path, &id)["claim"]["previous"].clone();
    assert_eq!(previous["agent"], "author-1", "{previous}");
    assert!(previous["since"].is_string(), "{previous}");
}

#[test]
fn a_stored_author_with_controls_is_escaped_in_the_text() {
    let fx = fixture();
    let (id, _) = started(&fx.path, Some("author-1"));
    let mut record = meta(&fx.path, &id);
    for fact in record["facts"].as_array_mut().unwrap() {
        if fact["k"] == "author" {
            fact["v"] = json!("a\u{1b}[31m\u{202e}b");
        }
    }
    let file = fx.path.join(".git/hostile-meta.json");
    std::fs::write(&file, record.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &meta_ref(&id), &blob]);
    let text = String::from_utf8(stw(&fx.path, None, &["change", "show", &id]).stdout).unwrap();
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{202e}'),
        "{text:?}"
    );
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
