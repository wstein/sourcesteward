//! The life of a claim on a Change: role, hand-over to a reviewer, release at the end, `--prune`.
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::change::{commit, fixture, git};

/// One `stw` call as `agent` (no `STW_ACTOR` when `None`), always with `--json`.
fn stw_as(repo: &Path, agent: Option<&str>, args: &[&str], exit: i32) -> Value {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .current_dir(repo)
        .stdin(Stdio::null())
        .env_remove("STW_ACTOR")
        .env_remove("STW_MODEL")
        .args(args)
        .arg("--json");
    if let Some(agent) = agent {
        command.env("STW_ACTOR", agent).env("STW_MODEL", "sonnet");
    }
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

fn started(repo: &Path, agent: Option<&str>) -> (String, std::path::PathBuf) {
    let doc = stw_as(
        repo,
        agent.or(Some("human")),
        &["change", "start", "--name", "work"],
        0,
    );
    let id = doc["change"]["id"].as_str().unwrap().to_owned();
    if agent.is_none() {
        stw_as(repo, Some("human"), &["claim", &id, "--release"], 0);
    }
    (id, doc["change"]["worktree"].as_str().unwrap().into())
}

fn claim_ref(id: &str) -> String {
    format!("refs/stw/claim/changes/{id}")
}

/// The stored claim record of a Change, or `None` when the ref is gone.
fn record(repo: &Path, id: &str) -> Option<Value> {
    let name = claim_ref(id);
    let found = git(repo, &["for-each-ref", "--format=%(refname)", &name]);
    (!found.is_empty())
        .then(|| serde_json::from_str(&git(repo, &["cat-file", "blob", &name])).unwrap())
}

/// A claim record as written before the field `role` existed.
fn legacy(repo: &Path, subject: &str, agent: &str) -> String {
    let head = git(repo, &["rev-parse", "HEAD"]);
    let body = json!({
        "v": 1, "subject": format!("change:{subject}"), "branch": "", "agent": agent,
        "created": "2026-12-18T10:00:00Z", "session": "", "task": "", "ref": "",
        "epoch": 1_766_052_000, "head_at_claim": head, "previous": null,
    });
    let file = repo.join(".git/legacy-claim.json");
    fs::write(&file, body.to_string()).unwrap();
    let blob = git(repo, &["hash-object", "-w", file.to_str().unwrap()]);
    git(repo, &["update-ref", &claim_ref(subject), &blob]);
    blob
}

fn saved(repo: &Path, agent: &str) -> (String, std::path::PathBuf, String) {
    let (id, ws) = started(repo, Some(agent));
    let head = commit(&ws, "notes.txt", "first\n", "Work one");
    stw_as(repo, Some(agent), &["change", "save", &id], 0);
    (id, ws, head)
}

#[test]
fn start_claims_as_author() {
    let fx = fixture();
    let (id, _) = started(&fx.path, Some("author-1"));
    let stored = record(&fx.path, &id).unwrap();
    assert_eq!(stored["agent"], "author-1");
    assert_eq!(stored["role"], "author");
    assert_eq!(stored["model"], "sonnet");
    let shown = stw_as(&fx.path, Some("author-1"), &["change", "show", &id], 0);
    let claim = &shown["data"]["change"]["claim"];
    assert_eq!(claim["actor"], "author-1", "{shown}");
    assert_eq!(claim["role"], "author");
    assert_eq!(claim["model"], "sonnet");
    assert!(claim["since"].as_str().unwrap().ends_with('Z'));
    assert!(claim.get("git_name").is_none(), "{claim}");
}

#[test]
fn review_start_hands_the_claim_to_the_reviewer_and_post_by_that_reviewer_releases_it() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path, "author-1");
    let doc = stw_as(
        &fx.path,
        Some("author-1"),
        &["review", "start", &id, "--reviewer", "rev-1"],
        0,
    );
    assert_eq!(doc["claim"]["agent"], "rev-1", "{doc}");
    assert_eq!(doc["claim"]["actor"], "rev-1", "{doc}");
    assert_eq!(doc["claim"]["role"], "reviewer");
    assert_eq!(doc["handed_over_from"]["agent"], "author-1");
    assert_eq!(doc["handed_over_from"]["actor"], "author-1");
    let stored = record(&fx.path, &id).unwrap();
    assert_eq!(stored["role"], "reviewer");
    assert_eq!(stored["previous"]["agent"], "author-1");
    assert_eq!(stored["work_owner"], "author-1");

    // the claim of the reviewer does not make the reviewer the owner: the vote stays independent
    let status = stw_as(&fx.path, Some("author-1"), &["review", "status", &id], 0);
    assert_eq!(
        status["data"]["items"][0]["workflow"]["owner"], "author-1",
        "{status}"
    );
    assert_eq!(status["data"]["items"][0]["claim"]["role"], "reviewer");
    assert_eq!(status["data"]["items"][0]["claim"]["actor"], "rev-1");

    // another agent's post leaves the claim of the reviewer
    let other = stw_as(
        &fx.path,
        Some("other-1"),
        &[
            "review",
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+1",
        ],
        0,
    );
    assert_eq!(other["claim_released"], Value::Null, "{other}");
    assert_eq!(record(&fx.path, &id).unwrap()["agent"], "rev-1");

    // the reviewer's own post releases it
    let own = stw_as(
        &fx.path,
        Some("rev-1"),
        &[
            "review",
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+1",
        ],
        0,
    );
    assert_eq!(own["entry"]["independent"], true, "{own}");
    assert_eq!(own["claim_released"]["actor"], "rev-1");
    assert_eq!(own["claim_released"]["actor"], "rev-1");
    // the claim goes back to the owner of the work
    let back = record(&fx.path, &id).unwrap();
    assert_eq!(
        (back["agent"].as_str(), back["role"].as_str()),
        (Some("author-1"), Some("author"))
    );
}

#[test]
fn review_start_without_a_reviewer_or_as_wip_keeps_the_author_claim() {
    let fx = fixture();
    let (id, _, _) = saved(&fx.path, "author-1");
    stw_as(
        &fx.path,
        Some("author-1"),
        &["review", "start", &id, "--wip", "--reviewer", "rev-1"],
        0,
    );
    assert_eq!(record(&fx.path, &id).unwrap()["agent"], "author-1");
    stw_as(&fx.path, Some("author-1"), &["review", "start", &id], 0);
    assert_eq!(record(&fx.path, &id).unwrap()["agent"], "author-1");
}

#[test]
fn land_and_abandon_release_the_claim_and_reopen_claims_as_author() {
    let fx = fixture();
    let (id, ws) = started(&fx.path, Some("author-1"));
    commit(&ws, "one", "one\n", "one");
    let landed = stw_as(&fx.path, Some("lander-1"), &["change", "land", &id], 0);
    // the lander held the claim while landing; the claim of the author was its previous owner
    assert_eq!(
        landed["data"]["items"][0]["changes"][0]["claim_released"]["actor"], "lander-1",
        "{landed}"
    );
    assert_eq!(
        landed["data"]["items"][0]["changes"][0]["claim_released"]["model"], "sonnet",
        "{landed}"
    );
    assert_eq!(
        landed["data"]["items"][0]["changes"][0]["claim_released"]["role"],
        "lander"
    );
    assert!(record(&fx.path, &id).is_none());

    let reopened = stw_as(&fx.path, Some("author-2"), &["change", "reopen", &id], 0);
    assert_eq!(
        reopened["data"]["items"][0]["changes"][0]["status"], "open",
        "{reopened}"
    );
    let stored = record(&fx.path, &id).unwrap();
    assert_eq!(
        (stored["agent"].as_str(), stored["role"].as_str()),
        (Some("author-2"), Some("author"))
    );

    let abandoned = stw_as(&fx.path, Some("author-2"), &["change", "abandon", &id], 0);
    assert_eq!(
        abandoned["data"]["items"][0]["changes"][0]["claim_released"]["actor"], "author-2",
        "{abandoned}"
    );
    assert!(record(&fx.path, &id).is_none());
}

#[test]
fn a_refused_land_leaves_the_claim_as_it_was() {
    let fx = fixture();
    let (id, ws) = started(&fx.path, Some("author-1"));
    commit(&ws, "one", "one\n", "one");
    let before = git(&fx.path, &["rev-parse", &claim_ref(&id)]);
    let refused = stw_as(
        &fx.path,
        Some("lander-1"),
        &["change", "land", &id, "--expect-head", &"0".repeat(40)],
        1,
    );
    assert_eq!(refused["outcome"], "refused", "{refused}");
    assert_eq!(git(&fx.path, &["rev-parse", &claim_ref(&id)]), before);
}

#[test]
fn abandon_preserves_an_unknown_model_in_the_released_claim() {
    let fx = fixture();
    let (id, _) = started(&fx.path, None);
    stw_as(&fx.path, None, &["claim", &id, "--as", "human"], 0);
    let doc = stw_as(&fx.path, None, &["change", "abandon", &id], 0);
    let claim = &doc["data"]["items"][0]["changes"][0]["claim_released"];
    assert_eq!(claim["actor"], "human", "{doc}");
    assert_eq!(claim.get("model"), Some(&Value::Null), "{doc}");
}

#[test]
fn the_human_claim_carries_the_git_name_and_a_record_without_role_stays_readable() {
    let fx = fixture();
    let (id, _) = started(&fx.path, None);
    let doc = stw_as(&fx.path, None, &["claim", &id, "--as", "human"], 0);
    assert_eq!(doc["claim"]["role"], "human", "{doc}");
    assert_eq!(doc["claim"]["git_name"], "T");
    let shown = stw_as(&fx.path, None, &["change", "show", &id], 0);
    assert_eq!(shown["data"]["change"]["claim"]["actor"], "human");
    assert_eq!(shown["data"]["change"]["claim"]["actor"], "human");
    assert_eq!(shown["data"]["change"]["claim"]["role"], "human");

    // records from before the field: `unknown`, except the agent `human`
    let (old, _) = started(&fx.path, None);
    legacy(&fx.path, &old, "terra-1");
    let shown = stw_as(&fx.path, None, &["change", "show", &old], 0);
    assert_eq!(
        shown["data"]["change"]["claim"]["actor"], "terra-1",
        "{shown}"
    );
    assert_eq!(
        shown["data"]["change"]["claim"]["actor"], "terra-1",
        "{shown}"
    );
    assert_eq!(shown["data"]["change"]["claim"]["role"], "unknown");
    legacy(&fx.path, &old, "human");
    let shown = stw_as(&fx.path, None, &["change", "show", &old], 0);
    assert_eq!(shown["data"]["change"]["claim"]["role"], "human");
    let listed = stw_as(&fx.path, None, &["claim", "--list"], 0);
    assert!(listed["claims"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["role"] == "human"));
}

#[test]
fn prune_releases_only_claims_of_landed_and_abandoned_changes_and_dry_run_writes_nothing() {
    let fx = fixture();
    let (open, _) = started(&fx.path, Some("author-1"));
    let (done, ws) = started(&fx.path, None);
    commit(&ws, "one", "one\n", "one");
    stw_as(&fx.path, None, &["change", "land", &done], 0);
    let (gone, _) = started(&fx.path, None);
    stw_as(&fx.path, None, &["change", "abandon", &gone], 0);
    legacy(&fx.path, &done, "codex");
    legacy(&fx.path, &gone, "terra-1");
    stw_as(&fx.path, Some("author-1"), &["claim", "main"], 0);
    let before = git(&fx.path, &["for-each-ref", "refs/stw/claim/"]);

    let planned = stw_as(&fx.path, None, &["claim", "--prune", "--dry-run"], 0);
    assert_eq!(planned["outcome"], "planned", "{planned}");
    let mut names: Vec<_> = planned["released"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["subject"].as_str().unwrap().to_owned(),
                c["status"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    names.sort();
    let mut expected = vec![
        (format!("change:{done}"), "landed".to_owned()),
        (format!("change:{gone}"), "abandoned".to_owned()),
    ];
    expected.sort();
    assert_eq!(names, expected);
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/claim/"]), before);

    let done_run = stw_as(&fx.path, None, &["claim", "--prune"], 0);
    assert_eq!(
        done_run["released"].as_array().unwrap().len(),
        2,
        "{done_run}"
    );
    assert_eq!(done_run["kept"], 2);
    assert!(record(&fx.path, &done).is_none() && record(&fx.path, &gone).is_none());
    assert!(record(&fx.path, &open).is_some());
    assert_eq!(
        git(
            &fx.path,
            &[
                "for-each-ref",
                "--format=%(refname)",
                "refs/stw/claim/branches/"
            ]
        ),
        "refs/stw/claim/branches/main"
    );
}

#[test]
fn status_rows_name_the_claim_or_null() {
    let fx = fixture();
    let (id, _, _) = saved(&fx.path, "author-1");
    let (free, ws) = started(&fx.path, None);
    commit(&ws, "two", "two\n", "two");
    stw_as(&fx.path, None, &["change", "save", &free], 0);
    let rows = stw_as(
        &fx.path,
        Some("author-1"),
        &["review", "status", "--all"],
        0,
    );
    let by = |want: &str| {
        rows["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == want)
            .unwrap_or_else(|| panic!("{rows}"))
            .clone()
    };
    assert_eq!(by(&id)["claim"]["actor"], "author-1");
    assert_eq!(by(&free)["claim"], Value::Null);
}

#[test]
fn the_owner_survives_a_released_claim_so_the_author_cannot_clear_their_own_change() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path, "auth-a");
    // the coordinator starts the request for the author's Change
    stw_as(
        &fx.path,
        Some("coord"),
        &["review", "start", &id, "--reviewer", "rev-r"],
        0,
    );
    let negative = stw_as(
        &fx.path,
        Some("rev-r"),
        &[
            "review",
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=-1",
        ],
        0,
    );
    assert_eq!(negative["entry"]["independent"], true, "{negative}");
    // the post gives the claim back to the author; with no claim at all the owner stays the author
    assert_eq!(record(&fx.path, &id).unwrap()["agent"], "auth-a");
    stw_as(&fx.path, Some("auth-a"), &["claim", &id, "--release"], 0);
    assert!(record(&fx.path, &id).is_none());
    let own = stw_as(
        &fx.path,
        Some("auth-a"),
        &[
            "review",
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+1",
        ],
        0,
    );
    assert_eq!(own["entry"]["independent"], false, "{own}");
    let status = stw_as(&fx.path, Some("auth-a"), &["review", "status", &id], 0);
    assert_eq!(
        status["data"]["items"][0]["workflow"]["owner"], "auth-a",
        "{status}"
    );
}

#[test]
fn a_reviewer_or_lander_claim_by_hand_needs_an_owner_of_the_work() {
    let fx = fixture();
    let (id, _, _) = saved(&fx.path, "author-1");
    let refused = stw_as(
        &fx.path,
        Some("rev-1"),
        &["claim", &id, "--steal", "--role", "reviewer"],
        0,
    );
    // author-1 holds it, so the owner stands and the claim is written with it
    assert_eq!(refused["claim"]["role"], "reviewer", "{refused}");
    assert_eq!(record(&fx.path, &id).unwrap()["work_owner"], "author-1");
    stw_as(&fx.path, Some("rev-1"), &["claim", &id, "--release"], 0);
    let (free, _) = started(&fx.path, None);
    let refused = stw_as(
        &fx.path,
        Some("rev-1"),
        &["claim", &free, "--role", "reviewer"],
        2,
    );
    assert_eq!(refused["error"]["code"], "no-owner", "{refused}");
    assert!(record(&fx.path, &free).is_none());
}
