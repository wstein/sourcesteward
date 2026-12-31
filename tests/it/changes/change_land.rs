//! `stw change land`, in throwaway repositories: the move of the target, the proofs that only close,
//! the refusals that leave everything as it was, parallel landings and interruption.
use super::change::retarget;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json as j, Value};

use super::change::*;
use super::change_close::{live, put, repo, snapshot};
use crate::common::Fx;

/// All single-Change landings have exactly one repository and one step.
fn land_step(report: &Value) -> &Value {
    assert_eq!(report["schema_version"], 5, "{report}");
    assert_eq!(report["command"], "change land", "{report}");
    let [item] = report["data"]["items"].as_array().unwrap().as_slice() else {
        panic!("one repository expected: {report}");
    };
    assert_eq!(item["dry_run"], report["outcome"] == "planned", "{report}");
    let [change] = item["changes"].as_array().unwrap().as_slice() else {
        panic!("one Change expected: {report}");
    };
    change
}

fn assert_stationary(step: &Value) {
    for name in ["before", "after"] {
        assert_eq!(step.get(name), Some(&Value::Null), "{step}");
    }
}

// Schema 5 reports the target and tips. Check how Git moved the ref in its own log.
fn assert_ref_update(fx: &Fx, branch: &str, head: &str) {
    let entry = git(
        &fx.path,
        &[
            "reflog",
            "show",
            "-1",
            "--format=%H %gs",
            &format!("refs/heads/{branch}"),
        ],
    );
    assert_eq!(entry, format!("{head} stw: change"));
}

fn assert_fast_forward(checkout: &Path, head: &str) {
    let entry = git(
        checkout,
        &["reflog", "show", "-1", "--format=%H %gs", "HEAD"],
    );
    assert_eq!(entry, format!("{head} merge {head}: Fast-forward"));
}

fn main_head(fx: &Fx) -> String {
    git(&fx.path, &["rev-parse", "refs/heads/main"])
}

fn status(dir: &Path) -> String {
    git(dir, &["status", "--porcelain"])
}

/// A new change with one commit that adds `file`.
fn change_with(fx: &Fx, file: &str) -> (String, PathBuf, String) {
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, file, &format!("{file}\n"), file);
    (id, ws, head)
}

/// `land` refuses with `code` and changes neither refs, worktree, data nor the main work tree.
fn refused(fx: &Fx, ws: &Path, args: &[&str], code: &str) -> Value {
    // S1: land first saves the clean work of the worktree; the refusal after it leaves that save
    stw(&fx.path, &["save", args[0]]);
    refused_as_is(fx, ws, args, code)
}

/// `refused` without the save before it.
fn refused_as_is(fx: &Fx, ws: &Path, args: &[&str], code: &str) -> Value {
    let before = (snapshot(fx, ws), status(&fx.path));
    let mut all = vec!["land"];
    all.extend(args);
    let doc = json(&fx.path, &all, if code == "merge-refused" { 1 } else { 2 });
    assert_eq!(doc["error"]["code"], code, "{doc}");
    assert_eq!(
        (snapshot(fx, ws), status(&fx.path)),
        before,
        "{code}: {doc}"
    );
    doc
}

#[test]
fn land_fast_forwards_the_checked_out_main_and_closes() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    put(&fx.path, "a", "local edit\n");
    let base = main_head(&fx);
    let doc = json(&fx.path, &["land", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"]);
    assert_eq!(land_step(&doc)["before"], base.as_str());
    assert_eq!(land_step(&doc)["after"], head.as_str());
    assert_eq!(land_step(&doc)["disposition"], "ancestor");
    assert_eq!(main_head(&fx), head);
    assert_eq!(fs::read_to_string(fx.path.join("one")).unwrap(), "one\n");
    // the unrelated local edit stays, and nothing else differs
    assert_eq!(status(&fx.path), "M a");
    assert!(ws.is_dir() && !live(&fx, &id));
    assert_eq!(
        git(&fx.path, &["branch", "--format=%(refname)"]),
        "refs/heads/main"
    );
    assert_eq!(doc["next"][0]["command"], format!("stw change reopen {id}"));
    assert_eq!(lock_files(&fx.path), Vec::<String>::new());

    // the way back opens the change; the target stays, so landing again only closes
    json(&fx.path, &["reopen", &id], 0);
    let doc = json(&fx.path, &["land", &id], 0);
    assert_stationary(land_step(&doc));
    assert_eq!(main_head(&fx), head);
}

#[test]
fn land_moves_a_branch_that_is_checked_out_nowhere_and_takes_master_without_main() {
    let fx = repo();
    git(&fx.path, &["branch", "release"]);
    let (id, _, head) = change_with(&fx, "one");
    retarget(&fx.path, &id, "release");
    let doc = json(&fx.path, &["land", &id, "--into", "release"], 0);
    assert_eq!(land_step(&doc)["landing"]["target"], "refs/heads/release");
    assert_eq!(land_step(&doc)["after"], head);
    assert_ref_update(&fx, "release", &head);
    assert_eq!(git(&fx.path, &["rev-parse", "release"]), head);
    assert_ne!(main_head(&fx), head);
    assert!(!fx.path.join("one").exists());

    let (id, ws, _) = change_with(&fx, "two");
    refused(&fx, &ws, &[&id, "--into", "nothing"], "missing-branch");
    refused(&fx, &ws, &[&id, "--into", "Main"], "missing-branch");
    git(&fx.path, &["switch", "-q", "-c", "other"]);
    git(&fx.path, &["branch", "-m", "main", "trunk"]);
    // a renamed target is never replaced, also not by another default branch
    refused(&fx, &ws, &[&id], "target-missing");
    git(&fx.path, &["branch", "master", "trunk"]);
    refused(&fx, &ws, &[&id], "target-missing");
    json(&fx.path, &["rebase", &id, "--onto", "master"], 0);
    let doc = json(&fx.path, &["land", &id], 0);
    assert_eq!(
        land_step(&doc)["landing"]["target"],
        "refs/heads/master",
        "{doc}"
    );
}

#[test]
fn land_updates_the_files_of_a_linked_work_tree_that_has_the_target() {
    let fx = repo();
    let other = crate::common::tempdir();
    let dir = other.path().join("w");
    git(
        &fx.path,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "release",
            dir.to_str().unwrap(),
        ],
    );
    let (id, ws, head) = change_with(&fx, "one");
    retarget(&fx.path, &id, "release");
    let second = other.path().join("w2");
    git(
        &fx.path,
        &[
            "worktree",
            "add",
            "-q",
            "-f",
            second.to_str().unwrap(),
            "release",
        ],
    );
    refused(
        &fx,
        &ws,
        &[&id, "--into", "release"],
        "target-checked-out-twice",
    );
    git(&fx.path, &["worktree", "remove", second.to_str().unwrap()]);
    json(&fx.path, &["land", &id, "--into", "release"], 0);
    assert_eq!(git(&dir, &["rev-parse", "HEAD"]), head);
    assert_eq!(fs::read_to_string(dir.join("one")).unwrap(), "one\n");
    assert_eq!(status(&dir), "");
}

#[test]
fn land_rebases_onto_a_moved_target_and_keeps_the_old_head() {
    let fx = repo();
    git(&fx.path, &["branch", "stack"]);
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    let two = commit(&ws, "two", "2\n", "two");
    git(&fx.path, &["config", "rebase.updateRefs", "true"]);
    git(&ws, &["branch", "at-two"]);
    let moved = commit(&fx.path, "other", "o\n", "other");

    let doc = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(land_step(&doc)["rebase_needed"], true, "{doc}");
    assert_eq!(main_head(&fx), moved);
    assert!(live(&fx, &id));

    let doc = json(&fx.path, &["land", &id], 0);
    assert_eq!(
        land_step(&doc)["rebased"][0]["before"],
        two.as_str(),
        "{doc}"
    );
    let landed = main_head(&fx);
    assert_eq!(git(&fx.path, &["rev-parse", "main~2"]), moved);
    assert_eq!(
        git(&fx.path, &["log", "-2", "--format=%s", "main"]),
        "two\none"
    );
    assert_eq!(git(&fx.path, &["rev-parse", "at-two"]), two);
    assert_eq!(status(&fx.path), "");
    assert_eq!(land_step(&doc)["after"], landed.as_str());
    // the old head stays reachable from the closed record
    assert!(git(
        &fx.path,
        &["for-each-ref", &format!("refs/stw/recovery/{id}/")]
    )
    .contains(&two));
    json(&fx.path, &["reopen", &id], 0);
    let doc = json(&fx.path, &["land", &id], 0);
    assert_stationary(land_step(&doc));
}

#[test]
fn a_rebase_conflict_leaves_everything_as_it_was() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    commit(&ws, "a", "mine\n", "mine");
    commit(&fx.path, "a", "theirs\n", "theirs");
    let doc = refused(&fx, &ws, &[&id], "rebase-conflict");
    assert!(
        doc["error"]["message"].as_str().unwrap().contains(" a"),
        "{doc}"
    );
    refused(&fx, &ws, &[&id, "--dry-run"], "rebase-conflict");
    assert!(!git(&ws, &["reflog", "HEAD"]).contains("reset"));
}

#[test]
fn work_that_the_target_has_already_only_closes() {
    // cherry-pick, squash, and content that came another way
    for kind in ["patch-id", "tree"] {
        let fx = repo();
        let (id, ws) = start(&fx.path);
        let one = commit(&ws, "one", "1\n", "one");
        let two = commit(&ws, "two", "2\n", "two");
        commit(&fx.path, "other", "o\n", "other");
        if kind == "patch-id" {
            git(&fx.path, &["cherry-pick", &one, &two]);
        } else {
            git(&fx.path, &["merge", "-q", "--squash", &two]);
            git(&fx.path, &["commit", "-qm", "squash"]);
        }
        commit(&fx.path, "later", "l\n", "later");
        let before = main_head(&fx);
        let doc = json(&fx.path, &["land", &id, "--check", "false"], 0);
        assert_stationary(land_step(&doc));
        assert_eq!(land_step(&doc)["disposition"], kind, "{doc}");
        assert_eq!(land_step(&doc)["landing"]["checks"], j!([]));
        assert_eq!(main_head(&fx), before);
    }
}

#[test]
fn the_tree_proof_refuses_a_file_in_place_of_a_parent_directory() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, "d/x", "work");
    git(&ws, &["add", "-N", "d/x"]);
    wcommit(&ws, "nested file");
    json(&ws, &["save"], 0);
    commit(&fx.path, "d", "target", "file in place of directory");
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "main"]);
    let doc = json(&fx.path, &["land", &id, "--into", "o/main", "--dry-run"], 2);
    assert_eq!(doc["error"]["code"], "not-landed", "{doc}");
}

#[test]
fn the_tree_proof_checks_the_last_sibling_and_a_directory_in_place_of_a_file() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    for i in 0..10_000 {
        put(&ws, &format!("wide/sub/{i:05}"), "same\n");
    }
    fs::remove_file(ws.join("a")).unwrap();
    git(&ws, &["add", "-N", "wide"]);
    json(&ws, &["commit", "-m", "wide", "--", "a"], 0);
    super::change::wamend(&ws, "wide");
    json(&ws, &["save"], 0);
    let tip = git(&ws, &["rev-parse", "HEAD"]);
    git(&fx.path, &["merge", "-q", "--squash", &tip]);
    put(&fx.path, "other", "only here");
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "also other"]);
    let check = |exit| {
        git(&fx.path, &["update-ref", "refs/remotes/o/main", "main"]);
        json(
            &fx.path,
            &["land", &id, "--into", "o/main", "--dry-run"],
            exit,
        )
    };
    let before = std::time::Instant::now();
    let match_all = check(0);
    eprintln!("10,000 siblings, landing preview: {:?}", before.elapsed());
    assert_eq!(land_step(&match_all)["disposition"], "tree", "{match_all}");
    assert_eq!(
        land_step(&match_all)["carry"]["paths"]
            .as_array()
            .unwrap()
            .len(),
        10_001
    );
    commit(&fx.path, "wide/sub/09999", "different", "last file differs");
    let last = check(2);
    assert!(
        last["error"]["message"]
            .as_str()
            .unwrap()
            .contains("wide/sub/09999"),
        "{last}"
    );
    git(&fx.path, &["restore", "--source=HEAD^", "wide/sub/09999"]);
    fs::create_dir(fx.path.join("a")).unwrap();
    commit(&fx.path, "a/file", "replacement", "directory in place of a");
    let directory = check(2);
    assert_eq!(directory["error"]["code"], "not-landed", "{directory}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), tip);
}

#[test]
fn content_that_differs_is_not_taken_for_landed() {
    let fx = repo();
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "HEAD"]);
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    let theirs = commit(&fx.path, "one", "other\n", "one");
    git(&fx.path, &["update-ref", "refs/remotes/o/main", &theirs]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");

    // a mode change only
    let (id, ws) = start(&fx.path);
    fs::set_permissions(ws.join("a"), fs::Permissions::from_mode(0o755)).unwrap();
    wcommit(&ws, "mode");
    use std::os::unix::fs::PermissionsExt;
    commit(&fx.path, "a", "a\nmore\n", "a");
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "HEAD"]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");

    // a removed file counts only when it is gone there
    let (id, ws) = start(&fx.path);
    fs::remove_file(ws.join("a")).unwrap();
    json(&ws, &["commit", "-m", "rm", "--", "a"], 0);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");
}

#[test]
fn a_remote_tracking_branch_proves_and_never_moves() {
    let fx = repo();
    let (id, _ws, head) = change_with(&fx, "one");
    git(&fx.path, &["update-ref", "refs/remotes/origin/main", &head]);
    let before = main_head(&fx);
    let doc = json(&fx.path, &["land", &id, "--into", "origin/main"], 0);
    assert_stationary(land_step(&doc));
    assert_eq!(main_head(&fx), before);
    assert_eq!(git(&fx.path, &["rev-parse", "origin/main"]), head);
}

/// The work is in `origin/<branch>`; the local branch is behind it. Returns the id, the worktree and the work head.
fn landed_upstream(fx: &Fx, branch: &str) -> (String, PathBuf, String) {
    let (id, ws, head) = change_with(fx, "one");
    if branch != "main" {
        retarget(&fx.path, &id, branch);
    }
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            &head,
        ],
    );
    (id, ws, head)
}

#[test]
fn land_fast_forwards_a_target_that_is_behind_upstream_and_closes() {
    // checked out: the files follow the ref
    let fx = repo();
    let (id, ws, head) = landed_upstream(&fx, "main");
    let base = main_head(&fx);
    let doc = json(&fx.path, &["land", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"], "{doc}");
    assert_eq!(land_step(&doc)["before"], base.as_str());
    assert_eq!(land_step(&doc)["after"], head.as_str());
    assert_eq!(main_head(&fx), head);
    assert_eq!(fs::read_to_string(fx.path.join("one")).unwrap(), "one\n");
    assert!(ws.is_dir() && !live(&fx, &id));
    assert_eq!(git(&fx.path, &["rev-parse", "origin/main"]), head);

    // checked out nowhere: the ref moves with a compare-and-swap
    let fx = repo();
    git(&fx.path, &["branch", "release"]);
    let (id, ws, head) = landed_upstream(&fx, "release");
    let doc = json(&fx.path, &["land", &id, "--into", "release"], 0);
    assert_eq!(land_step(&doc)["landing"]["target"], "refs/heads/release");
    assert_eq!(land_step(&doc)["after"], head);
    assert_ref_update(&fx, "release", &head);
    assert_eq!(git(&fx.path, &["rev-parse", "release"]), head);
    assert!(ws.is_dir() && !live(&fx, &id));
    assert_ne!(main_head(&fx), head);
}

#[test]
fn upstream_fast_forward_reports_no_checks_run() {
    let fx = repo();
    let (id, _, head) = landed_upstream(&fx, "main");
    let doc = json(&fx.path, &["land", &id, "--check", "printf sample"], 0);
    assert_eq!(land_step(&doc)["after"], head, "{doc}");
    assert_eq!(land_step(&doc)["landing"]["checks"], j!([]), "{doc}");
}

#[test]
fn the_upstream_fast_forward_is_planned_and_a_dry_run_writes_nothing() {
    let fx = repo();
    git(&fx.path, &["branch", "release"]);
    let (id, ws, head) = landed_upstream(&fx, "release");
    let before = (snapshot(&fx, &ws), status(&fx.path));
    let doc = json(
        &fx.path,
        &[
            "land",
            &id,
            "--into",
            "release",
            "--dry-run",
            "--check",
            "touch must-not-exist",
        ],
        0,
    );
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(land_step(&doc)["landing"]["checks"], j!([]), "{doc}");
    assert!(!ws.join("must-not-exist").exists());
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"], "{doc}");
    assert_eq!(land_step(&doc)["after"], head.as_str(), "{doc}");
    assert_eq!((snapshot(&fx, &ws), status(&fx.path)), before);
}

#[test]
fn a_target_that_diverged_from_upstream_is_refused_and_untouched() {
    let fx = repo();
    git(&fx.path, &["branch", "release"]);
    let (id, ws, _head) = landed_upstream(&fx, "release");
    git(&fx.path, &["switch", "-q", "release"]);
    commit(&fx.path, "local", "l\n", "only here");
    git(&fx.path, &["switch", "-q", "main"]);
    let doc = refused(&fx, &ws, &[&id, "--into", "release"], "landed-upstream");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("diverged"),
        "{doc}"
    );
}

#[test]
fn a_local_change_that_the_upstream_fast_forward_would_overwrite_is_refused() {
    let fx = repo();
    let (id, ws, _head) = landed_upstream(&fx, "main");
    put(&fx.path, "one", "mine\n");
    let before = main_head(&fx);
    let doc = json(&fx.path, &["land", &id], 1);
    assert_eq!(doc["error"]["code"], "merge-refused", "{doc}");
    assert_eq!(main_head(&fx), before);
    assert_eq!(fs::read_to_string(fx.path.join("one")).unwrap(), "mine\n");
    assert!(ws.is_dir() && live(&fx, &id));
}

#[test]
fn a_moved_head_is_never_work_that_landed() {
    let fx = repo();
    commit(&fx.path, "m", "m\n", "m");
    // nothing made here
    let (id, ws) = start(&fx.path);
    refused(&fx, &ws, &[&id], "no-commits");
    git(&ws, &["checkout", "-q", "--detach", "HEAD~1"]);
    refused(&fx, &ws, &[&id], "no-commits");

    // unsaved work, then the worktree moved back to main: main must not be taken for the work
    for command in ["checkout", "reset"] {
        let (id, ws, lost) = change_with(&fx, command);
        match command {
            "checkout" => git(&ws, &["checkout", "-q", "--detach", "main"]),
            _ => git(&ws, &["reset", "-q", "--hard", "main"]),
        };
        let doc = refused(&fx, &ws, &[&id], "worktree-not-at-work-head");
        assert!(doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&lost[..7]));
    }

    // two commits beside each other
    let (id, ws, _) = change_with(&fx, "first");
    json(&ws, &["save"], 0);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    commit(&ws, "second", "2\n", "second");
    refused(&fx, &ws, &[&id], "several-work-heads");
}

#[test]
fn merge_commits_are_landed_forward_but_never_flattened() {
    let fx = repo();
    let (id, ws, one) = change_with(&fx, "one");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    commit(&ws, "side", "s\n", "side");
    git(&ws, &["merge", "-q", "--no-ff", "-m", "merge", &one]);
    json(&ws, &["save"], 0);
    let doc = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(land_step(&doc)["rebase_needed"], false, "{doc}");
    commit(&fx.path, "other", "o\n", "other");
    refused(&fx, &ws, &[&id], "merge-commits");
}

#[test]
fn what_is_in_the_way_is_never_written_over() {
    let fx = repo();
    let (id, ws, first) = change_with(&fx, "one");
    put(&fx.path, "one", "mine, untracked");
    // a head that was never saved is recorded before the move is tried
    let doc = json(&fx.path, &["land", &id], 1);
    assert_eq!(doc["writes"], j!(["local-ref", "file"]), "{doc}");
    assert_eq!(reference(&fx, &id, "head"), first);
    refused(&fx, &ws, &[&id], "merge-refused");
    fs::remove_file(fx.path.join("one")).unwrap();

    // an ignored file of the target
    git(&ws, &["add", "-f", "-A"]);
    put(&ws, "x.log", "tracked");
    git(&ws, &["add", "-f", "x.log"]);
    git(&ws, &["commit", "-qm", "log"]);
    json(&ws, &["save"], 0);
    put(&fx.path, "x.log", "ignored, mine");
    refused(&fx, &ws, &[&id], "merge-refused");
    assert_eq!(
        fs::read_to_string(fx.path.join("x.log")).unwrap(),
        "ignored, mine"
    );
    fs::remove_file(fx.path.join("x.log")).unwrap();

    // an ignored file of the worktree that the rebase would write over
    let (id, ws, _) = change_with(&fx, "two");
    json(&ws, &["save"], 0);
    put(&fx.path, "build/out", "from main");
    git(&fx.path, &["add", "-f", "build/out"]);
    git(&fx.path, &["commit", "-qm", "tracked build"]);
    put(&ws, "build/out", "mine");
    refused(&fx, &ws, &[&id], "ignored-in-the-way");
}

#[test]
fn an_open_operation_on_the_target_is_refused() {
    let fx = repo();
    let (id, ws, _) = change_with(&fx, "one");
    put(&fx.path.join(".git"), "MERGE_HEAD", &main_head(&fx));
    refused(&fx, &ws, &[&id], "target-in-operation");
    fs::remove_file(fx.path.join(".git/MERGE_HEAD")).unwrap();
    put(
        &fx.path.join(".git"),
        "rebase-merge/head-name",
        "refs/heads/main\n",
    );
    refused(&fx, &ws, &[&id], "target-in-operation");
}

#[test]
fn what_closing_would_refuse_is_refused_before_the_move() {
    let fx = repo();
    let (id, ws, _) = change_with(&fx, "one");
    put(&ws, "new", "x");
    refused(&fx, &ws, &[&id], "uncommitted-work");
}

#[test]
fn expect_head_names_the_reviewed_head() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let other = main_head(&fx);
    refused(&fx, &ws, &[&id, "--expect-head", &other], "review-outdated");
    let doc = json(&fx.path, &["land", &id, "--expect-head", &head[..12]], 2);
    assert_eq!(doc["error"]["code"], "short-sha", "{doc}");
    commit(&fx.path, "other", "o\n", "other");
    refused(&fx, &ws, &[&id, "--expect-head", &head], "review-outdated");
    git(&fx.path, &["reset", "-q", "--hard", &other]);
    let doc = json(&fx.path, &["land", &id, "--expect-head", &head], 0);
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"], "{doc}");
}

#[test]
fn checks_run_on_the_rebased_head_and_a_failure_moves_nothing() {
    let fx = repo();
    let seen = crate::common::tempdir();
    let file = seen.path().join("seen");
    let (id, ws, _) = change_with(&fx, "one");
    let moved = commit(&fx.path, "other", "o\n", "other");
    let record = format!(
        "git rev-parse HEAD >> {0}; test -f other; pwd >> {0}",
        file.display()
    );
    let doc = json(
        &fx.path,
        &["land", &id, "--check", &record, "--check", "false"],
        1,
    );
    assert_eq!(doc["error"]["code"], "check-failed", "{doc}");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("stays rebased"),
        "{doc}"
    );
    assert_eq!(doc["writes"], j!(["local-ref", "worktree", "file"]));
    assert_eq!(main_head(&fx), moved);
    assert!(live(&fx, &id));
    let head = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        format!("{head}\n{}\n", ws.display())
    );
    for (check, code) in [
        ("git commit -q --allow-empty -m no", "check-changed-head"),
        ("touch left", "check-left-files"),
    ] {
        let (id, ws, _) = change_with(&fx, code);
        let before = main_head(&fx);
        let doc = json(&fx.path, &["land", &id, "--check", check], 1);
        assert_eq!(doc["error"]["code"], code, "{doc}");
        assert_eq!(main_head(&fx), before);
        assert!(ws.is_dir() && live(&fx, &id));
    }
}

/// A check that commits to the main work tree, `times` times.
fn move_main(fx: &Fx, marks: &Path, times: usize) -> String {
    format!(
        "n=$(($(ls {marks} | wc -l))); if [ $n -lt {times} ]; then touch {marks}/$n; \
         git -C {repo} commit -q --allow-empty -m moved$n; fi",
        marks = marks.display(),
        repo = fx.path.display()
    )
}

#[test]
fn a_target_that_moves_while_landing_is_read_again_and_at_most_three_times() {
    let fx = repo();
    let marks = crate::common::tempdir();
    let (id, _, _) = change_with(&fx, "one");
    let doc = json(
        &fx.path,
        &["land", &id, "--check", &move_main(&fx, marks.path(), 1)],
        0,
    );
    assert_eq!(
        land_step(&doc)["rebased"].as_array().unwrap().len(),
        1,
        "{doc}"
    );
    assert_eq!(git(&fx.path, &["log", "-2", "--format=%s"]), "one\nmoved0");

    let marks = crate::common::tempdir();
    let (id, _, _) = change_with(&fx, "two");
    let doc = json(
        &fx.path,
        &["land", &id, "--check", &move_main(&fx, marks.path(), 9)],
        1,
    );
    assert_eq!(doc["error"]["code"], "target-moved", "{doc}");
    assert_eq!(git(&fx.path, &["log", "-1", "--format=%s"]), "moved2");
    assert!(live(&fx, &id));

    // rewound while the check ran
    let (id, _, _) = change_with(&fx, "three");
    let rewind = format!("git -C {} reset -q --hard HEAD~1", fx.path.display());
    let doc = json(&fx.path, &["land", &id, "--check", &rewind], 1);
    assert_eq!(doc["error"]["code"], "target-moved", "{doc}");
    assert_eq!(git(&fx.path, &["log", "-1", "--format=%s"]), "moved1");
}

#[test]
fn a_dry_run_writes_nothing() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    commit(&fx.path, "other", "o\n", "other");
    let before = (snapshot(&fx, &ws), main_head(&fx));
    let objects = git(&fx.path, &["count-objects"]);
    let doc = json(
        &fx.path,
        &["land", &id, "--dry-run", "--check", "touch no"],
        0,
    );
    assert_eq!(doc["outcome"], "planned", "{doc}");
    assert_eq!(land_step(&doc)["after"], head.as_str());
    assert_eq!(land_step(&doc)["commits"].as_array().unwrap().len(), 1);
    assert_eq!(doc["writes"], j!([]));
    assert_eq!((snapshot(&fx, &ws), main_head(&fx)), before);
    assert_eq!(git(&fx.path, &["count-objects"]), objects);
    assert!(!ws.join("no").exists());
}

#[test]
fn parallel_landings_move_the_checked_out_main_one_after_the_other() {
    let fx = repo();
    let ids: Vec<String> = (0..4)
        .map(|n| change_with(&fx, &format!("f{n}")).0)
        .collect();
    let bin = crate::common::tempdir();
    let seen = bin.path().join("seen");
    let busy = bin.path().join("busy");
    let path = fake_git_wrapping(
        bin.path(),
        "--ff-only",
        &format!(
            "mkdir '{}' 2>/dev/null || echo overlap >> '{}'\nsleep 0.2",
            busy.display(),
            seen.display()
        ),
        &format!("rmdir '{}' 2>/dev/null", busy.display()),
    );
    std::thread::scope(|scope| {
        let runs: Vec<_> = ids
            .iter()
            .map(|id| scope.spawn(|| run_with_path(&fx.path, &["land", id], &path)))
            .collect();
        for run in runs {
            let out = run.join().unwrap();
            // three attempts: a run that lost every time says so and keeps its change
            assert!(matches!(out.status.code(), Some(0 | 1)), "{out:?}");
        }
    });
    assert!(!seen.exists(), "two moves of the target overlapped");
    assert_eq!(status(&fx.path), "");
    for (n, id) in ids.iter().enumerate() {
        if live(&fx, id) {
            json(&fx.path, &["land", id], 0);
        }
        assert!(fx.path.join(format!("f{n}")).is_file(), "f{n}");
    }
    assert_eq!(status(&fx.path), "");
}

#[test]
fn a_commit_that_appears_after_the_move_keeps_the_change_open() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let bin = crate::common::tempdir();
    let path = fake_git_wrapping(
        bin.path(),
        "--ff-only",
        "",
        &format!(
            "echo late > '{ws}/late'; '{git}' -C '{ws}' add late; '{git}' -C '{ws}' commit -qm late -m 'Stw-Id: {id}' >&2",
            ws = ws.display(),
            git = real_git().display()
        ),
    );
    let doc = json_with_path(&fx.path, &["land", &id], &path, 1);
    assert_eq!(doc["error"]["code"], "close-failed", "{doc}");
    assert_eq!(
        doc["error"]["next"][0]["command"],
        format!("stw change land {id} --into main")
    );
    assert_eq!(main_head(&fx), head);
    assert!(live(&fx, &id) && ws.is_dir());
    let doc = json(&fx.path, &["land", &id], 0);
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"], "{doc}");
    assert!(fx.path.join("late").is_file());
}

#[test]
fn an_interrupt_leaves_a_state_that_says_how_to_go_on() {
    // during the checks: nothing moved
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    let doc = json(
        &fx.path,
        &["land", &id, "--check", "kill -INT $PPID; sleep 0.2"],
        130,
    );
    assert_eq!(doc["error"]["code"], "interrupted", "{doc}");
    assert_eq!(main_head(&fx), base);
    assert!(live(&fx, &id) && ws.is_dir());

    // during the move: git is not stopped halfway, and the message names the command that finishes
    let bin = crate::common::tempdir();
    let path = fake_git_wrapping(bin.path(), "--ff-only", "", "kill -TERM $PPID; sleep 0.2");
    let doc = json_with_path(&fx.path, &["land", &id], &path, 130);
    assert_eq!(main_head(&fx), head);
    assert_eq!(status(&fx.path), "");
    assert!(live(&fx, &id));
    assert_eq!(
        doc["error"]["next"][0]["command"],
        format!("stw change land {id} --into main")
    );
    json(&fx.path, &["land", &id], 0);
    assert!(!live(&fx, &id));

    // after the target moves: the worktree stays in place
    let (id, ws, head) = change_with(&fx, "two");
    put(&ws, ".env", "y");
    let path = fake_git_wrapping(bin.path(), "--ff-only", "", "kill -INT $PPID; sleep 0.2");
    let doc = json_with_path(&fx.path, &["land", &id], &path, 130);
    assert_eq!(main_head(&fx), head, "{doc}");
    assert!(live(&fx, &id));
    assert_eq!(fs::read_to_string(ws.join(".env")).unwrap(), "y");
    json(&fx.path, &["land", &id], 0);

    // right after the rebase
    let (id, ws, _) = change_with(&fx, "three");
    let moved = commit(&fx.path, "other", "o\n", "other");
    let path = fake_git_wrapping(bin.path(), "reset --keep", "", "kill -INT $PPID; sleep 0.2");
    let doc = json_with_path(&fx.path, &["land", &id], &path, 130);
    assert_eq!(doc["error"]["code"], "interrupted", "{doc}");
    assert_eq!(main_head(&fx), moved);
    assert_eq!(status(&ws), "");
    assert_eq!(json(&fx.path, &[], 0)["notices"], j!([]));
    let doc = json(&fx.path, &["land", &id], 0);
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"], "{doc}");
}

#[test]
fn work_is_followed_through_moves_amends_and_rebases_of_the_worktree() {
    // saved work, then the worktree moved: the work is still the saved head
    let fx = repo();
    let (id, ws, work) = change_with(&fx, "one");
    json(&ws, &["save"], 0);
    commit(&fx.path, "m", "m\n", "m");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    json(&ws, &["save"], 0);
    git(&ws, &["reset", "-q", "--hard", "HEAD~1"]);
    let doc = refused(&fx, &ws, &[&id], "worktree-not-at-work-head");
    assert!(doc["error"]["message"]
        .as_str()
        .unwrap()
        .contains(&work[..7]));
    git(&ws, &["checkout", "-q", "--detach", &work]);
    json(&fx.path, &["land", &id], 0);
    assert!(fx.path.join("one").is_file());

    // an amend that was never saved: its first version is not work that still has to land
    let (id, ws, _) = change_with(&fx, "two");
    json(&ws, &["save"], 0);
    wamend(&ws, "two, amended");
    let amended = git(&ws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["land", &id], 0);
    assert_eq!(main_head(&fx), amended);

    // checkout after the landing
    let (id, ws, head) = change_with(&fx, "three");
    json(&ws, &["save"], 0);
    git(&fx.path, &["merge", "-q", "--ff-only", &head]);
    git(&ws, &["checkout", "-q", "--detach", "HEAD~1"]);
    let doc = json(&fx.path, &["land", &id], 0);
    assert_stationary(land_step(&doc));

    // a rebase by hand that drops a commit the target already has
    let (id, ws) = start(&fx.path);
    let picked = commit(&ws, "picked", "p\n", "picked");
    commit(&ws, "own", "o\n", "own");
    git(&fx.path, &["cherry-pick", "--no-ff", &picked]);
    git(&ws, &["rebase", "-q", "main"]);
    json(&fx.path, &["land", &id], 0);
    assert!(fx.path.join("own").is_file());
}

#[test]
fn a_partial_landing_is_not_a_landing() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    commit(&ws, "two", "2\n", "two");
    commit(&fx.path, "other", "o\n", "other");
    git(&fx.path, &["cherry-pick", &one]);
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "HEAD"]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");
}

#[test]
fn a_merge_with_content_of_its_own_is_not_proved_by_patch_ids() {
    let fx = repo();
    let (id, ws, one) = change_with(&fx, "one");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    let side = commit(&ws, "side", "s\n", "side");
    git(&ws, &["merge", "-q", "--no-ff", "--no-commit", &one]);
    // in a file that the target changes too: only the merge tells the difference
    fs::write(ws.join("side"), "only here\n").unwrap();
    git(&ws, &["add", "side"]);
    git(&ws, &["commit", "-qm", "merge"]);
    json(&ws, &["save"], 0);
    commit(&fx.path, "other", "o\n", "other");
    git(&fx.path, &["cherry-pick", &one, &side]);
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "HEAD"]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");
}

#[test]
fn odd_file_names_are_compared_as_bytes() {
    use std::os::unix::ffi::OsStrExt;
    let fx = repo();
    let (id, ws) = start(&fx.path);
    // the file system of macOS takes only UTF-8 names
    let latin1 = std::ffi::OsStr::from_bytes(if cfg!(target_os = "linux") {
        b"caf\xe9"
    } else {
        "caf\u{e9}".as_bytes()
    });
    fs::write(ws.join(latin1), "x").unwrap();
    fs::write(ws.join(" lead"), "y").unwrap();
    git(&ws, &["add", "-N", "."]);
    wcommit(&ws, "names");
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "HEAD"]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");
    // the same content by another commit is proved
    fs::write(fx.path.join(latin1), "x").unwrap();
    fs::write(fx.path.join(" lead"), "y").unwrap();
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "same"]);
    let doc = json(&fx.path, &["land", &id], 0);
    assert_stationary(land_step(&doc));
}

#[test]
fn a_stopped_rebase_in_the_worktree_is_refused_and_a_resolved_one_lands() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    commit(&ws, "a", "mine\n", "mine");
    // saved: the resolved commit replaces it
    json(&ws, &["save"], 0);
    commit(&fx.path, "a", "theirs\n", "theirs");
    let stopped = std::process::Command::new("git")
        .current_dir(&ws)
        .args(["rebase", "main"])
        .output()
        .unwrap();
    assert!(!stopped.status.success());
    refused(&fx, &ws, &[&id], "operation-in-progress");
    put(&ws, "a", "both\n");
    git(&ws, &["add", "a"]);
    git(&ws, &["-c", "core.editor=true", "rebase", "--continue"]);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["land", &id], 0);
    assert_eq!(main_head(&fx), head);
}

#[test]
fn local_changes_in_the_way_stay_and_are_not_stashed() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    commit(&ws, "a", "mine\n", "mine");
    json(&ws, &["save"], 0);
    put(&fx.path, "a", "local\n");
    git(&fx.path, &["config", "merge.autostash", "true"]);
    refused(&fx, &ws, &[&id], "merge-refused");
    assert_eq!(fs::read_to_string(fx.path.join("a")).unwrap(), "local\n");
    assert_eq!(git(&fx.path, &["stash", "list"]), "");
}

#[test]
fn land_works_from_inside_the_worktree_and_its_subfolder() {
    for subdir in ["", "nested"] {
        let fx = repo();
        let (id, ws, head) = change_with(&fx, "one");
        let cwd = ws.join(subdir);
        fs::create_dir_all(&cwd).unwrap();
        put(&ws, "build.log", "ignored");

        let doc = json(&cwd, &["land", &id], 0);
        assert_eq!(land_step(&doc)["landing"]["worktree_removed"], false);
        assert_eq!(fs::read_to_string(ws.join("build.log")).unwrap(), "ignored");
        assert!(cwd.is_dir() && !live(&fx, &id));
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
        let again = json(&cwd, &["land", &id], 2);
        assert_eq!(again["error"]["code"], "change-closed");
        let commit = json(&ws, &["commit", "-m", "late"], 2);
        assert!(commit.to_string().contains("stw change start"), "{commit}");
        let back = json(&ws, &["reopen", &id], 0);
        assert_eq!(back["data"]["items"][0]["changes"][0]["from"], "in-place");
        assert!(live(&fx, &id));
    }
}

#[test]
fn ten_changes_leave_no_branch_and_their_worktrees_in_place() {
    let fx = repo();
    for n in 0..10 {
        let (id, _, _) = change_with(&fx, &format!("f{n}"));
        json(&fx.path, &["land", &id], 0);
    }
    assert_eq!(
        git(&fx.path, &["branch", "--format=%(refname)"]),
        "refs/heads/main"
    );
    // the landed worktrees remain registered
    assert_eq!(git(&fx.path, &["worktree", "list"]).lines().count(), 11);
    let names: Vec<_> = fs::read_dir(fx.path.join(".worktrees"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(names.len(), 10);
    assert!(!fx.path.join(".worktrees/.trash").exists());
    assert_eq!(lock_files(&fx.path), Vec::<String>::new());
    assert_eq!(status(&fx.path), "");
}

#[test]
fn a_head_of_unclear_origin_is_work_that_must_land() {
    let fx = repo();
    // a reflog text that no git writes counts as work
    let (id, ws) = start(&fx.path);
    let tree = git(&ws, &["rev-parse", "HEAD^{tree}"]);
    let made = git(
        &ws,
        &[
            "commit-tree",
            &tree,
            "-p",
            "HEAD",
            "-m",
            &format!("made elsewhere\n\nStw-Id: {id}"),
        ],
    );
    git(
        &ws,
        &["update-ref", "-m", "frobnicate: something", "HEAD", &made],
    );
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "HEAD"]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");

    // unsaved work below a commit that HEAD only moved to
    let (id, ws, one) = change_with(&fx, "one");
    let tree = git(&ws, &["rev-parse", "HEAD^{tree}"]);
    let above = git(
        &ws,
        &[
            "commit-tree",
            &tree,
            "-p",
            &one,
            "-m",
            &format!("on top\n\nStw-Id: {id}"),
        ],
    );
    git(&ws, &["reset", "-q", "--hard", &above]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");

    // no reflog at all
    let (id, ws, _) = change_with(&fx, "two");
    fs::remove_file(fx.path.join(".git/worktrees").join(&id).join("logs/HEAD")).unwrap();
    refused(&fx, &ws, &[&id], "origin-unknown");
}

#[test]
fn the_wait_for_another_move_is_bounded() {
    let fx = repo();
    let (id, ws, _) = change_with(&fx, "one");
    json(&ws, &["save"], 0);
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(fx.path.join(".git/stw/changes/repository.flock"))
        .unwrap();
    lock.lock().unwrap();
    let base = main_head(&fx);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["change", "land", &id, "--json"])
        .env("STW_CHANGE_MOVE_WAIT", "1")
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "repository-busy", "{doc}");
    assert_eq!(main_head(&fx), base);
    assert!(live(&fx, &id) && ws.is_dir());
}

#[test]
fn a_head_ref_that_moves_during_the_move_is_not_deleted() {
    let fx = repo();
    let (id, _, head) = change_with(&fx, "one");
    let bin = crate::common::tempdir();
    let base = main_head(&fx);
    let reference = format!("refs/stw/changes/{id}/head");
    let path = fake_git_wrapping(
        bin.path(),
        "--ff-only",
        "",
        &format!(
            "'{}' -C '{}' update-ref {reference} {base} >&2",
            real_git().display(),
            fx.path.display()
        ),
    );
    let doc = json_with_path(&fx.path, &["land", &id], &path, 1);
    assert_eq!(doc["error"]["code"], "close-failed", "{doc}");
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), base);
    assert_eq!(main_head(&fx), head);
}

#[test]
fn a_mode_that_the_target_does_not_have_is_not_landed() {
    use std::os::unix::fs::PermissionsExt;
    let fx = repo();
    let (id, ws) = start(&fx.path);
    fs::set_permissions(ws.join("a"), fs::Permissions::from_mode(0o755)).unwrap();
    commit(&ws, "a", "changed\n", "content and mode");
    // the same content, the old mode
    commit(&fx.path, "a", "changed\n", "content only");
    commit(&fx.path, "other", "o\n", "other");
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "HEAD"]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");
}

#[test]
fn a_mode_that_the_target_took_and_undid_is_not_landed() {
    use std::os::unix::fs::PermissionsExt;
    let fx = repo();
    let (id, ws) = start(&fx.path);
    fs::set_permissions(ws.join("a"), fs::Permissions::from_mode(0o755)).unwrap();
    let work = commit(&ws, "a", "changed\n", "content and mode");
    commit(&fx.path, "other", "o\n", "other");
    git(&fx.path, &["cherry-pick", &work]);
    fs::set_permissions(fx.path.join("a"), fs::Permissions::from_mode(0o644)).unwrap();
    git(&fx.path, &["commit", "-qam", "mode back"]);
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "HEAD"]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");
}

#[test]
fn an_amend_of_another_commit_does_not_replace_the_saved_one() {
    let fx = repo();
    let (id, ws, saved) = change_with(&fx, "one");
    json(&ws, &["save"], 0);
    // beside it, then amended: the saved commit is still work
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    commit(&ws, "other", "o\n", "other");
    wamend(&ws, "other, amended");
    let doc = refused(&fx, &ws, &[&id], "several-work-heads");
    assert!(
        git(&fx.path, &["cat-file", "-t", &saved]) == "commit",
        "{doc}"
    );

    // amended twice, and reset then committed again: both replace the saved commit
    for way in ["amend", "reset"] {
        let (id, ws, _) = change_with(&fx, way);
        json(&ws, &["save"], 0);
        if way == "amend" {
            for n in ["x", "y"] {
                fs::write(ws.join(way), n).unwrap();
                git(&ws, &["commit", "-qa", "--amend", "--no-edit"]);
            }
        } else {
            git(&ws, &["reset", "-q", "--soft", "HEAD~1"]);
            fs::write(ws.join(way), "redone").unwrap();
            git(&ws, &["reset", "-q"]);
            git(&ws, &["add", "-N", "."]);
            wcommit(&ws, "redone");
        }
        let head = git(&ws, &["rev-parse", "HEAD"]);
        json(&fx.path, &["land", &id], 0);
        assert_eq!(main_head(&fx), head, "{way}");
    }
}

#[test]
fn a_title_that_says_fast_forward_is_work() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    commit(
        &ws,
        "one",
        "1\n",
        "Fast-forward the cache, Already up to date",
    );
    git(&fx.path, &["update-ref", "refs/remotes/o/main", "HEAD"]);
    refused(&fx, &ws, &[&id, "--into", "o/main"], "not-landed");
}

#[test]
fn a_rebase_that_was_quit_halfway_replaces_nothing() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    let two = commit(&ws, "two", "2\n", "two");
    json(&ws, &["save"], 0);
    let base = commit(&fx.path, "m", "m\n", "m");
    let out = std::process::Command::new("git")
        .current_dir(&ws)
        .env("GIT_SEQUENCE_EDITOR", "sed -i.bak '1s/^pick/edit/'")
        .args(["rebase", "-i", "main"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    git(&ws, &["rebase", "--quit"]);
    let doc = json(&fx.path, &["land", &id], 2);
    assert_eq!(doc["error"]["code"], "commits-would-drop", "{doc}");
    // also after an explicit save the quit run replaced nothing
    json(&ws, &["save"], 0);
    let doc = json(&fx.path, &["land", &id], 2);
    assert_eq!(doc["error"]["code"], "several-work-heads", "{doc}");
    assert_eq!(main_head(&fx), base);
    assert!(live(&fx, &id));
    assert!(
        git(&fx.path, &["for-each-ref", "refs/stw/"]).contains(&two)
            || git(&ws, &["cat-file", "-t", &two]) == "commit"
    );
}

#[test]
fn a_fixup_by_hand_onto_a_moved_target_lands() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "f\n", "feature");
    commit(&ws, "f", "f, fixed\n", "fixup! feature");
    json(&ws, &["save"], 0);
    commit(&fx.path, "m", "m\n", "m");
    let out = std::process::Command::new("git")
        .current_dir(&ws)
        .env("GIT_SEQUENCE_EDITOR", "true")
        .args(["rebase", "-i", "--autosquash", "main"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let head = git(&ws, &["rev-parse", "HEAD"]);
    json(&fx.path, &["land", &id], 0);
    assert_eq!(main_head(&fx), head);
}

#[test]
fn a_land_killed_between_its_rebase_and_the_record_names_the_way_out() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    json(&ws, &["save"], 0);
    commit(&fx.path, "other", "o\n", "other");
    let bin = crate::common::tempdir();
    let path = fake_git_wrapping(bin.path(), "reset --keep", "", "kill -KILL $PPID");
    let out = run_with_path(&fx.path, &["land", &id], &path);
    assert_eq!(out.status.code(), None, "{out:?}");
    let doc = json(&fx.path, &["land", &id], 2);
    let way = format!("git -C {} checkout --detach {head}", ws.display());
    assert!(
        doc["error"]["message"].as_str().unwrap().contains(&way),
        "{doc}"
    );
    git(&ws, &["checkout", "-q", "--detach", &head]);
    json(&fx.path, &["land", &id], 0);
    assert!(fx.path.join("one").is_file());
}

#[test]
fn a_commit_that_was_taken_over_counts_for_one_only() {
    // the first one is picked as it is, or changed by a conflict: it stands for one of the two only
    for conflict in [false, true] {
        let fx = repo();
        let (id, ws) = start(&fx.path);
        // the same author, second and message
        for file in ["one", "two"] {
            fs::write(ws.join(file), file).unwrap();
            git(&ws, &["add", file]);
            git(&ws, &["commit", "-qm", "wip", "--date=@1700000000 +0000"]);
        }
        json(&ws, &["save"], 0);
        let base = commit(&fx.path, if conflict { "one" } else { "m" }, "m\n", "m");
        // stop after the first commit
        let editor = r#"f() { { head -n 1 "$1"; echo break; tail -n +2 "$1"; } > "$1.n" && mv "$1.n" "$1"; }; f"#;
        let rebase = |args: &[&str]| {
            std::process::Command::new("git")
                .current_dir(&ws)
                .env("GIT_SEQUENCE_EDITOR", editor)
                .env("GIT_EDITOR", "true")
                .arg("rebase")
                .args(args)
                .output()
                .unwrap()
        };
        let out = rebase(&["-i", "main"]);
        assert_eq!(out.status.success(), !conflict, "{out:?}");
        if conflict {
            fs::write(ws.join("one"), "both").unwrap();
            git(&ws, &["add", "one"]);
            let out = rebase(&["--continue"]);
            assert!(out.status.success(), "{out:?}");
        }
        git(&ws, &["rebase", "--quit"]);
        let doc = json(&fx.path, &["land", &id], 2);
        assert_eq!(doc["error"]["code"], "commits-would-drop", "{doc}");
        json(&ws, &["save"], 0);
        let doc = json(&fx.path, &["land", &id], 2);
        assert_eq!(doc["error"]["code"], "several-work-heads", "{doc}");
        assert_eq!(main_head(&fx), base);
    }
}

#[test]
fn exact_head_does_not_close_a_late_patch_equivalent_amend() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let bin = crate::common::tempdir();
    let path = fake_git_wrapping(
        bin.path(),
        "--ff-only",
        "",
        &format!(
            "'{git}' -C '{ws}' commit --amend -qm late >&2",
            ws = ws.display(),
            git = real_git().display()
        ),
    );
    let doc = json_with_path(&fx.path, &["land", &id, "--expect-head", &head], &path, 1);
    assert_eq!(doc["error"]["code"], "close-failed", "{doc}");
    assert_eq!(
        doc["error"]["next"][0]["command"],
        format!("stw change show {id}")
    );
    assert_eq!(main_head(&fx), head);
    assert_ne!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert!(live(&fx, &id) && ws.is_dir());
}

#[test]
fn exact_head_rechecks_the_worktree_after_landing_preflight() {
    let fx = repo();
    let base = main_head(&fx);
    let (id, ws, head) = change_with(&fx, "one");
    let bin = crate::common::tempdir();
    let path = fake_git_wrapping(
        bin.path(),
        "status --porcelain",
        "",
        &format!(
            "if test ! -f '{done}'; then touch '{done}'; '{git}' -C '{ws}' commit --amend -qm late >&2; fi",
            done = bin.path().join("amended").display(),
            ws = ws.display(),
            git = real_git().display()
        ),
    );
    let doc = json_with_path(&fx.path, &["land", &id, "--expect-head", &head], &path, 1);
    assert_eq!(doc["error"]["code"], "review-outdated", "{doc}");
    assert_eq!(main_head(&fx), base);
    assert_ne!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert!(live(&fx, &id) && ws.is_dir());
}

/// The arguments of a leased landing onto the checked-out `main`.
fn leased<'a>(id: &'a str, head: &'a str, base: &'a str) -> Vec<&'a str> {
    vec![
        "land",
        id,
        "--into",
        "refs/heads/main",
        "--expect-head",
        head,
        "--expect-target",
        base,
    ]
}

#[test]
fn leased_preview_of_a_checked_out_target_is_read_only() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    put(&fx.path, "a", "local edit\n");
    let mut args = leased(&id, &head, &base);
    args.extend(["--check", "touch must-not-exist", "--dry-run"]);
    let before = (
        snapshot(&fx, &ws),
        git(&fx.path, &["count-objects"]),
        status(&fx.path),
    );
    let plan = json(&fx.path, &args, 0);
    assert_eq!(land_step(&plan)["landing"]["target"], "refs/heads/main");
    assert_eq!(land_step(&plan)["after"], head);
    assert_eq!(land_step(&plan)["before"], base);
    assert_eq!(land_step(&plan)["landing"]["work_heads"], j!([head]));
    assert_eq!(land_step(&plan)["commits"][0]["hash"], head);
    assert_eq!(plan["writes"], j!([]));
    assert_eq!(
        land_step(&plan)["landing"]["checks"],
        j!([{"command":"touch must-not-exist","commit":null,"ok":null}])
    );
    assert_ne!(land_step(&plan)["before"], land_step(&plan)["after"]);
    assert_eq!(land_step(&plan)["rebase_needed"], false);
    assert_eq!(land_step(&plan)["landing"]["lease_apply_supported"], true);
    assert_eq!(land_step(&plan).get("carry"), Some(&Value::Null));
    let mut plain = args.clone();
    plain.retain(|a| *a != "--json");
    let out = stw(&fx.path, &plain);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains(&format!(
            "would fast-forward the checked-out branch in {}",
            real(&fx.path).display()
        )),
        "{text}"
    );
    assert!(!text.contains("would be refused"), "{text}");
    assert_eq!(
        (
            snapshot(&fx, &ws),
            git(&fx.path, &["count-objects"]),
            status(&fx.path)
        ),
        before
    );
    assert!(!ws.join("must-not-exist").exists());
}

#[test]
fn leased_preview_finds_a_blocker_after_a_megabyte_of_unrelated_ignored_names() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, "z.log", "tracked");
    git(&ws, &["add", "-f", "z.log"]);
    git(&ws, &["commit", "-qm", "log"]);
    json(&ws, &["save"], 0);
    let tip = git(&ws, &["rev-parse", "HEAD"]);
    let base = main_head(&fx);
    let mut args = leased(&id, &tip, &base);
    args.push("--dry-run");
    let prefix = "a".repeat(220);
    for i in 0..4800 {
        put(&fx.path, &format!("{prefix}-{i}.log"), "");
    }
    let clear = json(&fx.path, &args, 0);
    assert_eq!(clear["writes"], j!([]));
    put(&fx.path, "z.log", "local");
    let blocked = json(&fx.path, &args, 2);
    assert_eq!(
        blocked["error"]["code"], "target-worktree-dirty",
        "{blocked}"
    );
    assert!(blocked["error"]["message"]
        .as_str()
        .unwrap()
        .contains("z.log"));
    assert_eq!(blocked["writes"], j!([]));
    assert_eq!(main_head(&fx), base);
}

#[test]
fn leased_preview_protects_ignored_local_files() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    put(&ws, "x.log", "tracked");
    git(&ws, &["add", "-f", "x.log"]);
    git(&ws, &["commit", "-qm", "log"]);
    json(&ws, &["save"], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let base = main_head(&fx);
    put(&fx.path, "x.log", "local notes");
    let before = snapshot(&fx, &ws);
    let mut args = leased(&id, &head, &base);
    args.push("--dry-run");
    let doc = json(&fx.path, &args, 2);
    assert_eq!(doc["error"]["code"], "target-worktree-dirty", "{doc}");
    assert!(
        doc["error"]["next"][0]["command"]
            .as_str()
            .unwrap_or("")
            .contains("git --literal-pathspecs stash push --all -- <paths>"),
        "{doc}"
    );
    assert!(doc["error"]["message"].as_str().unwrap().contains("x.log"));
    assert_eq!(doc["writes"], j!([]));
    assert_eq!(snapshot(&fx, &ws), before);
    assert_eq!(
        fs::read_to_string(fx.path.join("x.log")).unwrap(),
        "local notes"
    );
}

#[test]
fn leased_preview_quotes_blocked_paths_and_counts_omitted_paths() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let paths = ["a space.log", "a,comma.log", "a'quote.log", "a\nline.log"]
        .into_iter()
        .map(str::to_owned)
        .chain((0..21).map(|i| format!("z{i:02}.log")))
        .collect::<Vec<_>>();
    for file in &paths {
        put(&ws, file, "tracked");
        git(&ws, &["add", "-f", "--", file]);
    }
    git(&ws, &["commit", "-qm", "log files"]);
    json(&ws, &["save", &id], 0);
    for file in &paths {
        put(&fx.path, file, "local");
    }
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let base = main_head(&fx);
    let before = snapshot(&fx, &ws);
    let mut args = leased(&id, &head, &base);
    args.push("--dry-run");
    let doc = json(&fx.path, &args, 2);
    let error = &doc["error"];
    assert_eq!(error["code"], "target-worktree-dirty", "{doc}");
    let message = error["message"].as_str().unwrap();
    assert!(
        message.lines().any(|line| line.trim() == "'a space.log'"),
        "{doc}"
    );
    assert!(
        message.lines().any(|line| line.trim() == "a,comma.log"),
        "{doc}"
    );
    assert!(message.contains("\\012"), "{doc}");
    assert!(message.contains("5 more"), "{doc}");
    assert!(
        error["next"][0]["command"]
            .as_str()
            .unwrap()
            .contains("status --short --ignored"),
        "{doc}"
    );
    assert_eq!(doc["writes"], j!([]));
    assert_eq!(snapshot(&fx, &ws), before);
}

#[test]
fn leased_apply_fast_forwards_a_checked_out_target_beside_an_untouched_local_change() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    put(&fx.path, "a", "local edit\n");
    let doc = json(&fx.path, &leased(&id, &head, &base), 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"], "{doc}");
    assert_eq!(land_step(&doc)["before"], base.as_str());
    assert_eq!(land_step(&doc)["after"], head.as_str());
    assert_fast_forward(&fx.path, &head);
    assert_eq!(main_head(&fx), head);
    assert_eq!(fs::read_to_string(fx.path.join("one")).unwrap(), "one\n");
    assert_eq!(status(&fx.path), "M a");
    assert_eq!(git(&fx.path, &["stash", "list"]), "");
    assert!(ws.is_dir() && !live(&fx, &id));
    assert_eq!(lock_files(&fx.path), Vec::<String>::new());
}

#[test]
fn leased_apply_refuses_a_fast_forward_over_a_local_change_and_changes_nothing() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, "a", "mine\n", "mine");
    json(&ws, &["save"], 0);
    let base = main_head(&fx);
    put(&fx.path, "a", "local\n");
    let args = leased(&id, &head, &base);
    let doc = refused(&fx, &ws, &args[1..], "target-worktree-dirty");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .lines()
            .any(|line| line == "  a"),
        "{doc}"
    );
    assert_eq!(fs::read_to_string(fx.path.join("a")).unwrap(), "local\n");
    // an untracked file in the way counts, too, and so does the preview
    fs::write(fx.path.join("a"), "a\n").unwrap();
    let (id2, ws2) = start(&fx.path);
    let head2 = commit(&ws2, "new", "mine\n", "new");
    json(&ws2, &["save"], 0);
    put(&fx.path, "new", "untracked\n");
    let mut args = leased(&id2, &head2, &base);
    args.push("--dry-run");
    refused(&fx, &ws2, &args[1..], "target-worktree-dirty");
    assert_eq!(main_head(&fx), base);
}

#[test]
fn leased_apply_refuses_an_untracked_file_at_a_parent_path() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    fs::create_dir(ws.join("parent")).unwrap();
    let head = commit(&ws, "parent/child", "mine\n", "Add child");
    json(&ws, &["save"], 0);
    let base = main_head(&fx);
    put(&fx.path, "parent", "untracked\n");
    let args = leased(&id, &head, &base);
    let doc = refused(&fx, &ws, &args[1..], "target-worktree-dirty");
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .lines()
            .any(|line| line == "  parent"),
        "{doc}"
    );
    assert_eq!(
        fs::read_to_string(fx.path.join("parent")).unwrap(),
        "untracked\n"
    );
    assert_eq!(main_head(&fx), base);
}

#[test]
fn leased_apply_to_a_checked_out_target_that_moved_is_refused() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    commit(&fx.path, "unrelated", "new target\n", "target moved");
    refused(&fx, &ws, &leased(&id, &head, &base)[1..], "target-outdated");
    assert!(live(&fx, &id));
}

#[test]
fn leased_apply_refuses_a_checked_out_target_in_the_middle_of_an_operation() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    let args = leased(&id, &head, &base);
    put(&fx.path.join(".git"), "MERGE_HEAD", &base);
    refused(&fx, &ws, &args[1..], "target-in-operation");
    fs::remove_file(fx.path.join(".git/MERGE_HEAD")).unwrap();
    // a rebase in a linked work tree that has the target
    git(&fx.path, &["switch", "-q", "--detach"]);
    let other = fx.path.join(".worktrees/other");
    git(
        &fx.path,
        &["worktree", "add", "-q", other.to_str().unwrap(), "main"],
    );
    let admin = PathBuf::from(git(&other, &["rev-parse", "--absolute-git-dir"]));
    put(&admin, "rebase-merge/head-name", "refs/heads/main\n");
    refused(&fx, &ws, &args[1..], "target-in-operation");
    fs::remove_dir_all(admin.join("rebase-merge")).unwrap();
    put(&admin, "MERGE_HEAD", &base);
    refused(&fx, &ws, &args[1..], "target-in-operation");
    assert_eq!(main_head(&fx), base);
}

#[test]
fn leased_apply_fast_forwards_in_the_linked_work_tree_that_has_the_target() {
    let fx = repo();
    let (id, _ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    git(&fx.path, &["switch", "-q", "--detach"]);
    let other = fx.path.join(".worktrees/other");
    git(
        &fx.path,
        &["worktree", "add", "-q", other.to_str().unwrap(), "main"],
    );
    let doc = json(&fx.path, &leased(&id, &head, &base), 0);
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"], "{doc}");
    assert_eq!(land_step(&doc)["after"], head);
    assert_fast_forward(&other, &head);
    assert_eq!(main_head(&fx), head);
    assert_eq!(fs::read_to_string(other.join("one")).unwrap(), "one\n");
}

#[test]
fn a_second_leased_run_after_the_fast_forward_only_closes() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    json(&ws, &["save"], 0);
    // what a run that died between the fast-forward and the close leaves
    git(&fx.path, &["merge", "-q", "--ff-only", &head]);
    let doc = json(&fx.path, &leased(&id, &head, &base), 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_stationary(land_step(&doc));
    assert_eq!(land_step(&doc)["carry"]["kind"], "ancestor");
    assert_eq!(main_head(&fx), head);
    assert!(ws.is_dir() && !live(&fx, &id));
    // a target that went past the lease without the work is still refused
    let (id2, ws2, head2) = change_with(&fx, "two");
    commit(&fx.path, "unrelated", "x\n", "moved");
    refused(
        &fx,
        &ws2,
        &leased(&id2, &head2, &head)[1..],
        "target-outdated",
    );
}

#[test]
fn leased_apply_moves_an_unchecked_out_target() {
    let fx = repo();
    let (id, _, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    git(&fx.path, &["branch", "landing", &base]);
    retarget(&fx.path, &id, "landing");
    let doc = json(
        &fx.path,
        &[
            "land",
            &id,
            "--into",
            "refs/heads/landing",
            "--expect-head",
            &head,
            "--expect-target",
            &base,
        ],
        0,
    );
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"], "{doc}");
    assert_eq!(land_step(&doc)["after"], head);
    assert_ref_update(&fx, "landing", &head);
    assert_eq!(land_step(&doc)["before"], base);
    assert_eq!(land_step(&doc)["landing"]["target"], "refs/heads/landing");
    assert_eq!(git(&fx.path, &["rev-parse", "refs/heads/landing"]), head);
    assert_eq!(main_head(&fx), base);
}

#[test]
fn leased_apply_refuses_a_stale_target_or_head_and_never_rebases() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    let advanced = commit(&fx.path, "unrelated", "new target\n", "target moved");
    let args = |wanted, target| {
        [
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            wanted,
            "--expect-target",
            target,
            "--dry-run",
        ]
    };
    refused(&fx, &ws, &args(&head, &base), "target-outdated");
    refused(&fx, &ws, &args(&base, &advanced), "review-outdated");
    refused(&fx, &ws, &args(&head, &advanced), "review-outdated");
}

#[test]
fn leased_apply_rechecks_the_target_after_checks() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    git(&fx.path, &["branch", "landing", &base]);
    retarget(&fx.path, &id, "landing");
    json(&fx.path, &["save", &id], 0);
    let action = format!(
        "'{}' -C '{}' update-ref refs/heads/landing {head} {base}",
        real_git().display(),
        fx.path.display()
    );
    let doc = json(
        &fx.path,
        &[
            "land",
            &id,
            "--into",
            "refs/heads/landing",
            "--expect-head",
            &head,
            "--expect-target",
            &base,
            "--check",
            &action,
        ],
        1,
    );
    assert_eq!(doc["error"]["code"], "target-outdated", "{doc}");
    assert_eq!(doc["writes"], j!([]));
    assert!(live(&fx, &id) && ws.is_dir());
    assert_eq!(git(&fx.path, &["rev-parse", "refs/heads/landing"]), head);
    assert_eq!(main_head(&fx), base);
}

#[test]
fn closing_only_preview_does_not_list_checks() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    git(&fx.path, &["merge", "-q", "--ff-only", &head]);
    let before = snapshot(&fx, &ws);
    let plan = json(&fx.path, &["land", &id, "--check", "false", "--dry-run"], 0);
    assert_stationary(land_step(&plan));
    assert_eq!(land_step(&plan)["landing"]["checks"], j!([]));
    assert_eq!(snapshot(&fx, &ws), before);
}

#[test]
fn leased_preview_and_close_report_the_same_proof() {
    for kind in ["ancestor", "patch-id", "tree"] {
        let fx = repo();
        let (id, ws, first) = change_with(&fx, "one");
        let target = "refs/heads/main";
        let head = if kind == "ancestor" {
            git(&fx.path, &["merge", "-q", "--ff-only", &first]);
            first
        } else {
            let second = commit(&ws, "two", "2\n", "two");
            commit(&fx.path, "unrelated", "u\n", "unrelated");
            if kind == "patch-id" {
                git(&fx.path, &["cherry-pick", &first, &second]);
            } else {
                git(&fx.path, &["merge", "-q", "--squash", &second]);
                git(&fx.path, &["commit", "-qm", "squash"]);
            }
            second
        };
        let against = main_head(&fx);
        let args = [
            "land",
            &id,
            "--into",
            target,
            "--expect-head",
            &head,
            "--expect-target",
            &against,
        ];
        let before = snapshot(&fx, &ws);
        let plan = json(&fx.path, &[args.as_slice(), &["--dry-run"]].concat(), 0);
        assert_eq!(land_step(&plan)["disposition"], kind, "{plan}");
        assert_eq!(land_step(&plan)["carry"]["kind"], kind);
        assert_eq!(land_step(&plan)["carry"]["against"], against);
        assert_stationary(land_step(&plan));
        assert_eq!(land_step(&plan)["landing"]["lease_apply_supported"], true);
        assert_eq!(snapshot(&fx, &ws), before);
        let actual = json(&fx.path, &args, 0);
        assert_stationary(land_step(&actual));
        assert_eq!(land_step(&actual)["carry"], land_step(&plan)["carry"]);
        assert_eq!(land_step(&actual)["disposition"], kind);
        assert_eq!(main_head(&fx), against);
    }
}

#[test]
fn lease_uses_the_qualified_ref_even_when_a_local_branch_shadows_the_remote_name() {
    let fx = repo();
    let (id, _, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    let remote = "refs/remotes/origin/main";
    git(&fx.path, &["branch", "origin/main", &base]);
    git(&fx.path, &["update-ref", remote, &head]);
    let plan = json(
        &fx.path,
        &[
            "land",
            &id,
            "--into",
            remote,
            "--expect-head",
            &head,
            "--expect-target",
            &head,
            "--dry-run",
        ],
        0,
    );
    assert_eq!(land_step(&plan)["landing"]["target"], remote);
    assert_eq!(land_step(&plan)["disposition"], "ancestor");
    assert_stationary(land_step(&plan));
    assert_eq!(
        git(&fx.path, &["rev-parse", "refs/heads/origin/main"]),
        base
    );
}

#[test]
fn a_target_lease_requires_a_full_ref_and_object_id() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    let base = main_head(&fx);
    let before = snapshot(&fx, &ws);
    for (target, wanted, code) in [
        ("main", base.as_str(), "target-ref-required"),
        ("refs/heads/main", &base[..12], "short-target-sha"),
    ] {
        let doc = json(
            &fx.path,
            &[
                "land",
                &id,
                "--into",
                target,
                "--expect-head",
                &head,
                "--expect-target",
                wanted,
                "--dry-run",
            ],
            2,
        );
        assert_eq!(doc["error"]["code"], code, "{doc}");
    }
    assert_eq!(snapshot(&fx, &ws), before);
}

fn prepare_args<'a>(id: &'a str, head: &'a str, target: &'a str) -> [&'a str; 8] {
    [
        "prepare",
        id,
        "--into",
        "refs/heads/main",
        "--expect-head",
        head,
        "--expect-target",
        target,
    ]
}

#[test]
fn prepare_rebases_and_saves_the_landing_range() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "work");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "advance", "target\n", "target");
    let report = json(&fx.path, &prepare_args(&id, &head, &onto), 0);
    let prepared = report["head"].as_str().unwrap();
    assert_eq!(report["disposition"], "rebased");
    assert_eq!(report["landing_range"], format!("{onto}..{prepared}"));
    assert_ne!(prepared, head);
    assert_eq!(main_head(&fx), onto);
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), prepared);
    let stored = json(&fx.path, &["show", &id], 0);
    assert_eq!(stored["data"]["change"]["head"], prepared);
    let sets = stored["data"]["change"]["patch_sets"].as_array().unwrap();
    assert_eq!(sets.len(), 2, "{stored}");
    let predecessors = git(
        &fx.path,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/stw/changes/{id}/pred/"),
        ],
    );
    assert_eq!(predecessors, head);
    assert_eq!(sets[0]["head"], head);
    assert_eq!(sets[1]["id"], stored["data"]["change"]["current"]);
    assert_eq!(sets[1]["head"], prepared);
    assert_eq!(sets[1]["predecessor"]["state"], "ok");
    assert_eq!(
        sets[1]["predecessor"]["value"],
        sets[0]["id"].as_str().unwrap()
    );
    let plan = json(
        &fx.path,
        &[
            "land",
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            prepared,
            "--expect-target",
            &onto,
            "--dry-run",
        ],
        0,
    );
    // Prepare still reports the two commit fields of schema 4.
    let commits: Vec<_> = land_step(&plan)["commits"].as_array().unwrap().iter()
        .map(|row| j!({"sha": row["hash"].as_str().unwrap(), "subject": row["title"].as_str().unwrap()}))
        .collect();
    assert_eq!(report["commits"], j!(commits));
}

#[test]
fn prepare_distinguishes_unchanged_integrated_and_empty() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "work");
    json(&fx.path, &["save", &id], 0);
    let base = main_head(&fx);
    let before = snapshot(&fx, &ws);
    let report = json(&fx.path, &prepare_args(&id, &head, &base), 0);
    assert_eq!(report["disposition"], "unchanged");
    assert_eq!(report["landing_range"], format!("{base}..{head}"));
    assert_eq!(snapshot(&fx, &ws), before);
    git(&fx.path, &["merge", "-q", "--ff-only", &head]);
    let before = snapshot(&fx, &ws);
    let report = json(&fx.path, &prepare_args(&id, &head, &head), 0);
    assert_eq!(report["disposition"], "already-integrated");
    assert_eq!(report["proof"]["kind"], "ancestor");
    assert_eq!(report["landing_range"], Value::Null);
    assert_eq!(snapshot(&fx, &ws), before);
    let (empty, worktree) = start(&fx.path);
    let before = snapshot(&fx, &worktree);
    let report = json(&fx.path, &prepare_args(&empty, &head, &head), 0);
    assert_eq!(report["disposition"], "no-work");
    assert_eq!(report["landing_range"], Value::Null);
    assert_eq!(snapshot(&fx, &worktree), before);
}

#[test]
fn prepare_refuses_stale_dirty_and_unsaved_states_without_writes() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "work");
    json(&fx.path, &["save", &id], 0);
    let base = main_head(&fx);
    let verify = |reviewed, onto, code| {
        let before = snapshot(&fx, &ws);
        let report = json(&fx.path, &prepare_args(&id, reviewed, onto), 2);
        assert_eq!(report["error"]["code"], code, "{report}");
        assert_eq!(report["writes"], j!([]));
        assert_eq!(snapshot(&fx, &ws), before);
    };
    verify(&head, &head, "target-outdated");
    verify(&base, &base, "review-outdated");
    put(&ws, "dirty", "untracked");
    verify(&head, &base, "uncommitted-work");
    fs::remove_file(ws.join("dirty")).unwrap();
    // a clean unsaved commit is saved first (S1); the review of the older head then no longer fits
    let later = commit(&ws, "later", "unsaved\n", "unsaved");
    let report = json(&fx.path, &prepare_args(&id, &head, &base), 1);
    assert_eq!(report["error"]["code"], "review-outdated", "{report}");
    assert_eq!(reference(&fx, &id, "head"), later);
}

#[test]
fn prepare_reports_conflicts_before_writing_objects_or_moving_any_ref() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "work");
    json(&fx.path, &["save", &id], 0);
    let onto = commit(&fx.path, "work", "conflict\n", "conflict");
    let before = (snapshot(&fx, &ws), git(&fx.path, &["count-objects"]));
    let report = json(&fx.path, &prepare_args(&id, &head, &onto), 2);
    assert_eq!(report["error"]["code"], "rebase-conflict");
    assert_eq!(report["writes"], j!([]));
    assert_eq!(
        (snapshot(&fx, &ws), git(&fx.path, &["count-objects"])),
        before
    );
    assert_eq!(main_head(&fx), onto);
}

/// A change with the commits `old` (by subject), saved, and then written again beside them with the same
/// subjects and another patch (what a rebase with a conflict resolution makes). `again` of the new
/// commits are made, after `parents` commits that no old head has. The second save is a rewrite, so the
/// first head stays a predecessor. Returns the id, the worktree, the old and the new saved head.
fn rewritten_change(
    fx: &Fx,
    old: &[(&str, &str)],
    again: &[(&str, &str)],
    parents: usize,
) -> (String, PathBuf, String, String) {
    let (id, ws) = start(&fx.path);
    let mut first = String::new();
    for (file, subject) in old {
        first = commit(&ws, file, &format!("{subject}\n"), subject);
    }
    json(&ws, &["save"], 0);
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    for n in 0..parents {
        commit(&ws, &format!("parent{n}"), "p\n", &format!("parent {n}"));
    }
    let mut new = String::new();
    for (file, subject) in again {
        new = commit(&ws, file, "resolved\n", subject);
    }
    let doc = json(&ws, &["save"], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rewrite",
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["after"],
        new.as_str(),
        "{doc}"
    );
    (id, ws, first, new)
}

const AB: [(&str, &str); 2] = [("a1", "feat a"), ("b1", "feat b")];

#[test]
fn a_head_that_the_target_has_closes_despite_older_saved_heads() {
    // also when the commits below the head were never in base..head (a rewritten parent change)
    for parents in [0, 2] {
        let fx = repo();
        let (id, _ws, old, new) = rewritten_change(&fx, &AB, &AB, parents);
        git(&fx.path, &["merge", "-q", "--ff-only", &new]);
        let out = stw(&fx.path, &["land", &id, "--expect-head", &new]);
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(0), "{text}");
        assert!(
            text.contains("other saved heads stay in refs/stw/recovery"),
            "{text}"
        );
        assert_eq!(main_head(&fx), new);
        assert!(!live(&fx, &id));
        // the older head stays reachable
        assert_eq!(git(&fx.path, &["cat-file", "-t", &old]), "commit");
    }
}

#[test]
fn a_closing_names_the_saved_heads_that_stay_in_json_too() {
    let fx = repo();
    let (id, _ws, _old, new) = rewritten_change(&fx, &AB, &AB, 0);
    git(&fx.path, &["merge", "-q", "--ff-only", &new]);
    let done = json(&fx.path, &["land", &id, "--expect-head", &new], 0);
    assert_eq!(land_step(&done)["other_heads_kept"], true, "{done}");
}

#[test]
fn a_head_that_the_target_lacks_keeps_the_old_refusals() {
    let fx = repo();
    // "feat b" is not written again: the new head would lose it
    let (id, ws, _old, new) = rewritten_change(&fx, &AB, &AB[..1], 0);
    refused(&fx, &ws, &[&id, "--expect-head", &new], "review-outdated");
    refused(&fx, &ws, &[&id], "several-work-heads");
}

#[test]
fn two_commits_with_one_subject_and_one_taken_over_stay_refused() {
    let fx = repo();
    let old = [("a1", "feat a"), ("b1", "feat b"), ("b2", "feat b")];
    let (id, ws, _old, new) = rewritten_change(&fx, &old, &old[..2], 0);
    refused(&fx, &ws, &[&id, "--expect-head", &new], "review-outdated");
    refused(&fx, &ws, &[&id], "several-work-heads");
}

#[test]
fn an_old_head_in_the_target_is_not_the_reviewed_head() {
    let fx = repo();
    let (id, ws, old, new) = rewritten_change(&fx, &AB, &AB, 0);
    git(&fx.path, &["merge", "-q", "--ff-only", &old]);
    refused(&fx, &ws, &[&id, "--expect-head", &old], "review-outdated");
    refused(&fx, &ws, &[&id, "--expect-head", &new], "review-outdated");
}

#[test]
fn an_unsaved_commit_is_not_hidden_by_a_head_that_the_target_has() {
    let fx = repo();
    let (id, ws, _old, new) = rewritten_change(&fx, &AB, &AB, 0);
    git(&fx.path, &["merge", "-q", "--ff-only", &new]);
    commit(&ws, "late", "l\n", "late");
    refused(&fx, &ws, &[&id, "--expect-head", &new], "review-outdated");
}

#[test]
fn expect_head_lands_a_change_without_older_heads_as_before() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    json(&ws, &["save"], 0);
    let doc = json(&fx.path, &["land", &id, "--expect-head", &head], 0);
    assert_ne!(land_step(&doc)["before"], land_step(&doc)["after"], "{doc}");
    assert_eq!(main_head(&fx), head);
}

#[test]
fn an_unsaved_commit_below_a_worktree_back_at_the_head_is_not_closed_over() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "one");
    json(&ws, &["save"], 0);
    // a commit that no record has, then the worktree is at the saved head again
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    let lost = commit(&ws, "lost", "l\n", "lost");
    git(&ws, &["checkout", "-q", "--detach", &head]);
    git(&fx.path, &["merge", "-q", "--ff-only", &head]);
    let doc = refused_as_is(&fx, &ws, &[&id, "--expect-head", &head], "review-outdated");
    assert!(
        doc["error"]["message"].as_str().unwrap().contains(&lost),
        "{doc}"
    );
    assert!(git(&fx.path, &["branch", "--contains", &lost]).is_empty());
}

#[test]
fn a_landing_with_an_expected_target_does_not_take_the_upstream_tip() {
    let fx = repo();
    let (id, ws, head) = landed_upstream(&fx, "main");
    let main = main_head(&fx);
    let doc = refused(
        &fx,
        &ws,
        &[
            &id,
            "--into",
            "refs/heads/main",
            "--expect-target",
            &main,
            "--expect-head",
            &head,
        ],
        "landed-upstream",
    );
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--expect-target"),
        "{doc}"
    );
}

#[test]
fn the_target_takes_the_upstream_tip_when_upstream_has_more_than_the_work() {
    let fx = repo();
    git(&fx.path, &["branch", "release"]);
    let (id, _ws, head) = landed_upstream(&fx, "release");
    let tip = git(
        &fx.path,
        &[
            "commit-tree",
            &format!("{head}^{{tree}}"),
            "-p",
            &head,
            "-m",
            "later upstream",
        ],
    );
    git(
        &fx.path,
        &["update-ref", "refs/remotes/origin/release", &tip],
    );
    let doc = json(&fx.path, &["land", &id, "--into", "release"], 0);
    assert_eq!(land_step(&doc)["after"], tip.as_str(), "{doc}");
    assert_eq!(git(&fx.path, &["rev-parse", "release"]), tip);
}

#[test]
fn a_failed_rebase_checkout_during_land_is_a_failed_run() {
    let fx = repo();
    let (id, ws, head) = change_with(&fx, "work");
    json(&fx.path, &["save", &id], 0);
    let target = commit(&fx.path, "up", "up\n", "upstream");
    let bin = tempfile::tempdir().unwrap();
    let path = fake_git(
        bin.path(),
        r#"case "$*" in *"reset --keep"*) exit 1;; esac"#,
    );
    let doc = json_with_path(&fx.path, &["land", &id], &path, 1);
    assert_eq!(doc["error"]["code"], "rebase-failed", "{doc}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(main_head(&fx), target);
}
