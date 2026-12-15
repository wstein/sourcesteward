//! `stw change publish`, against local bare repositories as remotes.
use std::path::PathBuf;

use serde_json::json as j;

use super::change::*;
use super::change_close::{put, repo};
use crate::common::Fx;

/// A fixture with a bare repository as `origin`.
fn published_repo() -> (Fx, tempfile::TempDir, PathBuf) {
    let fx = repo();
    let dir = tempfile::tempdir().unwrap();
    let bare = dir.path().join("remote.git");
    git(&fx.path, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    fx.set_origin_url(bare.to_str().unwrap());
    (fx, dir, bare)
}

fn named(fx: &Fx, name: &str) -> (String, PathBuf) {
    let doc = json(&fx.path, &["start", "--name", name], 0);
    (
        text(&doc["change"]["id"]),
        PathBuf::from(text(&doc["change"]["workspace"])),
    )
}

#[test]
fn publish_pushes_the_work_without_a_local_branch_and_states_the_gh_step() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "Fix it: don't $(touch pwned)");
    let one = commit(&ws, "one", "1\n", "one");
    let doc = json(&fx.path, &["publish", &id, "--dry-run"], 0);
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");

    let doc = json(&fx.path, &["publish", &id], 0);
    assert_eq!(doc["branch"], "fix-it-don-t-touch-pwned", "{doc}");
    assert_eq!(doc["kind"], "create");
    assert_eq!(git(&bare, &["rev-parse", "fix-it-don-t-touch-pwned"]), one);
    assert_eq!(
        git(&fx.path, &["branch", "--format=%(refname)"]),
        "refs/heads/main"
    );
    assert_eq!(
        doc["gh"],
        r"gh pr create --head 'fix-it-don-t-touch-pwned' --base main --title 'Fix it: don'\''t $(touch pwned)'"
    );
    assert!(doc["writes"].as_array().unwrap().contains(&j!("remote")));
    let doc = json(&fx.path, &["show", &id], 0);
    assert_eq!(doc["change"]["status"], "published", "{doc}");

    // again, after an amend of a commit that was never saved: the lease is the last push
    git(&ws, &["commit", "-q", "--amend", "-m", "one, again"]);
    let two = git(&ws, &["rev-parse", "HEAD"]);
    let doc = json(&fx.path, &["publish", &id], 0);
    assert_eq!(doc["kind"], "update", "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "fix-it-don-t-touch-pwned"]), two);
}

#[test]
fn publish_never_writes_over_what_it_did_not_push() {
    let (fx, _dir, bare) = published_repo();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(
        &fx.path,
        &["push", "-q", "origin", "HEAD~1:refs/heads/taken"],
    );
    // fetched and therefore known here: still not something this change pushed
    let old = git(&fx.path, &["rev-parse", "HEAD~1"]);
    git(&fx.path, &["update-ref", "refs/remotes/origin/taken", &old]);
    let (id, ws) = named(&fx, "one");
    let one = commit(&ws, "one", "1\n", "one");
    let doc = json(&fx.path, &["publish", &id, "--branch", "taken"], 1);
    assert_eq!(doc["error"]["code"], "lease-rejected", "{doc}");
    assert_ne!(git(&bare, &["rev-parse", "taken"]), one);

    json(&fx.path, &["publish", &id], 0);
    // somebody else moved the branch
    git(&bare, &["update-ref", "refs/heads/one", &base]);
    commit(&ws, "two", "2\n", "two");
    let doc = json(&fx.path, &["publish", &id], 1);
    assert_eq!(doc["error"]["code"], "lease-rejected", "{doc}");
    assert_eq!(git(&bare, &["rev-parse", "one"]), base);
}

#[test]
fn publish_refuses_names_and_remotes_before_anything() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "x");
    let doc = json(&fx.path, &["publish", &id], 1);
    assert_eq!(doc["error"]["code"], "no-commits", "{doc}");
    commit(&ws, "one", "1\n", "one");
    for branch in ["-f", "+x", "refs/heads/x", "stw/x", "HEAD", "a..b", "x/"] {
        let doc = json(
            &fx.path,
            &["publish", &id, &format!("--branch={branch}")],
            2,
        );
        assert_eq!(doc["error"]["code"], "bad-branch", "{branch}: {doc}");
    }
    for remote in ["elsewhere", "/tmp", "--all"] {
        let doc = json(
            &fx.path,
            &["publish", &id, &format!("--remote={remote}")],
            1,
        );
        assert_eq!(doc["error"]["code"], "unknown-remote", "{doc}");
    }
    git(&ws, &["switch", "-qc", "mine"]);
    let doc = json(&fx.path, &["publish", &id], 1);
    assert_eq!(doc["error"]["code"], "workspace-on-branch", "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");

    // a key of the repository that would run a program
    git(&ws, &["switch", "-q", "--detach"]);
    git_config(&fx, "[core]\n\tsshCommand = touch no\n");
    let doc = json(&fx.path, &["publish", &id], 1);
    assert_eq!(doc["error"]["code"], "push-failed", "{doc}");
    assert_eq!(git(&bare, &["for-each-ref"]), "");
}

#[test]
fn a_named_remote_is_used_and_remembered_and_closing_names_its_branch() {
    let (fx, dir, origin) = published_repo();
    let fork = dir.path().join("fork.git");
    git(&fx.path, &["init", "-q", "--bare", fork.to_str().unwrap()]);
    git(&fx.path, &["remote", "add", "fork", fork.to_str().unwrap()]);
    let (id, ws) = named(&fx, "x");
    commit(&ws, "one", "1\n", "one");
    json(&fx.path, &["publish", &id, "--remote", "fork"], 0);
    let two = commit(&ws, "two", "2\n", "two");
    json(&fx.path, &["publish", &id], 0);
    assert_eq!(git(&fork, &["rev-parse", "x"]), two);
    assert_eq!(git(&origin, &["for-each-ref"]), "");
    put(&ws, ".env", "y");
    let doc = json(&fx.path, &["abandon", &id], 0);
    assert_eq!(
        doc["remote_branch"],
        j!({"remote": "fork", "branch": "x"}),
        "{doc}"
    );
    assert_eq!(git(&fork, &["rev-parse", "x"]), two);
    let doc = json(&fx.path, &["reopen", &id], 0);
    assert_eq!(doc["status"], "published", "{doc}");
}

#[test]
fn publish_pushes_the_work_not_where_the_workspace_points_now() {
    let (fx, _dir, bare) = published_repo();
    let (id, ws) = named(&fx, "x");
    let work = commit(&ws, "one", "1\n", "one");
    commit(&fx.path, "m", "m\n", "m");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    json(&fx.path, &["publish", &id], 0);
    assert_eq!(git(&bare, &["rev-parse", "x"]), work);
    // two commits beside each other: stw does not pick one
    commit(&ws, "two", "2\n", "two");
    let doc = json(&fx.path, &["publish", &id], 1);
    assert_eq!(doc["error"]["code"], "several-work-heads", "{doc}");
}

#[test]
fn a_program_that_the_repository_names_for_any_remote_stops_the_push() {
    let (fx, dir, _) = published_repo();
    let fork = dir.path().join("fork.git");
    git(&fx.path, &["init", "-q", "--bare", fork.to_str().unwrap()]);
    git(&fx.path, &["remote", "add", "fork", fork.to_str().unwrap()]);
    let (id, ws) = named(&fx, "x");
    commit(&ws, "one", "1\n", "one");
    git(
        &fx.path,
        &[
            "config",
            "remote.fork.receivepack",
            "touch no; git-receive-pack",
        ],
    );
    let doc = json(&fx.path, &["publish", &id, "--remote", "fork"], 1);
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("receivepack"),
        "{doc}"
    );
    assert_eq!(git(&fork, &["for-each-ref"]), "");
}
