//! The owners of a Change: the owner of the request and the owner named by the claim are both owners,
//! and a vote of an owner is never independent.
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

use super::change::{commit, fixture};

fn stw_as(repo: &Path, agent: &str, args: &[&str], exit: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .stdin(Stdio::null())
        .env("STW_AGENT", agent)
        .env_remove("STW_MODEL")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

/// A saved Change of `auth-a`; the coordinator requested the review for `rev-r`.
fn requested(repo: &Path) -> (String, String) {
    let doc = stw_as(repo, "auth-a", &["change", "start", "--name", "work"], 0);
    let id = doc["change"]["id"].as_str().unwrap().to_owned();
    let ws = Path::new(doc["change"]["worktree"].as_str().unwrap());
    let head = commit(ws, "notes.txt", "first\n", "Work one");
    stw_as(repo, "auth-a", &["change", "save", &id], 0);
    stw_as(
        repo,
        "coord",
        &["review", "start", &id, "--reviewer", "rev-r"],
        0,
    );
    (id, head)
}

fn post(repo: &Path, agent: &str, head: &str) -> Value {
    stw_as(
        repo,
        agent,
        &["review", "post", "--head", head, "--vote", "Code-Review=+1"],
        0,
    )
}

#[test]
fn a_third_party_who_steals_the_claim_does_not_make_the_authors_vote_independent() {
    let fx = fixture();
    let (id, head) = requested(&fx.path);
    stw_as(&fx.path, "thief", &["claim", &id, "--steal"], 0);
    // the owner of the request and the owner of the claim are owners; neither votes independently
    assert_eq!(
        post(&fx.path, "auth-a", &head)["entry"]["independent"],
        false
    );
    assert_eq!(
        post(&fx.path, "thief", &head)["entry"]["independent"],
        false
    );
    assert_eq!(post(&fx.path, "rev-r", &head)["entry"]["independent"], true);
    let status = stw_as(&fx.path, "auth-a", &["review", "status", &id], 0);
    // The request records the coordinator as caller and the author as owner.
    let body = super::change::git(
        &fx.path,
        &[
            "show",
            "-s",
            "--format=%B",
            &format!("refs/stw/review/{id}/meta~3"),
        ],
    );
    assert!(
        body.lines()
            .any(|line| line == "Stw-Owner: auth-a" || line == "Stw-Owner: \"auth-a\""),
        "{body}"
    );
    assert_eq!(
        status["data"]["items"][0]["patch_sets"][0]["request"]["by"], "coord",
        "{status}"
    );
}

#[test]
fn a_reviewer_who_steals_as_reviewer_keeps_an_independent_vote_and_as_author_loses_it() {
    let fx = fixture();
    let doc = stw_as(
        &fx.path,
        "auth-a",
        &["change", "start", "--name", "work"],
        0,
    );
    let id = doc["change"]["id"].as_str().unwrap().to_owned();
    let ws = Path::new(doc["change"]["worktree"].as_str().unwrap());
    let head = commit(ws, "notes.txt", "first\n", "Work one");
    stw_as(&fx.path, "auth-a", &["change", "save", &id], 0);
    stw_as(&fx.path, "auth-a", &["review", "start", &id], 0);
    stw_as(
        &fx.path,
        "rev-r",
        &["claim", &id, "--steal", "--role", "reviewer"],
        0,
    );
    assert_eq!(post(&fx.path, "rev-r", &head)["entry"]["independent"], true);
    stw_as(&fx.path, "rev-q", &["claim", &id, "--steal"], 0);
    assert_eq!(
        post(&fx.path, "rev-q", &head)["entry"]["independent"],
        false
    );
}

#[test]
fn labels_are_allowed_to_the_request_owner_and_the_claim_owner_only() {
    let fx = fixture();
    let (id, _) = requested(&fx.path);
    stw_as(&fx.path, "thief", &["claim", &id, "--steal"], 0);
    let label = |agent: &str, exit: i32| {
        stw_as(&fx.path, agent, &["change", "label", &id, "add", "x"], exit)
    };
    label("rev-r", 2);
    label("coord", 2);
    label("auth-a", 0);
    label("thief", 0);
}
