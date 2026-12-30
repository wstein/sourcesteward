//! The target of a Change: stored at start, used by rebase, restack and land, and moved as one step.
use std::{fs, path::PathBuf, process::Command};

use serde_json::{json as value, Value};

use super::change::{commit, fixture, git, json, reference, start, stw};
use crate::common::Fx;

/// Change the facts of a record, to make one that an earlier version wrote.
fn rewrite(fx: &Fx, id: &str, edit: impl FnOnce(&mut Vec<Value>)) {
    let meta = format!("refs/stw/changes/{id}/meta");
    let mut doc: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta])).unwrap();
    edit(doc["facts"].as_array_mut().unwrap());
    let file = fx.path.join(".git/old-record");
    fs::write(&file, doc.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &meta, &blob]);
}

fn without_target(facts: &mut Vec<Value>) {
    facts.retain(|fact| fact["k"] != "target");
}

fn show(fx: &Fx, id: &str) -> Value {
    json(&fx.path, &["show", id], 0)["data"]["change"].clone()
}

fn started(fx: &Fx, dir: &std::path::Path, extra: &[&str]) -> (String, PathBuf) {
    let mut args = vec!["start", "--name", "work"];
    args.extend(extra);
    let doc = json(dir, &args, 0);
    assert!(doc["error"].is_null(), "{}: {doc}", fx.path.display());
    let change = &doc["change"];
    (
        change["id"].as_str().unwrap().to_owned(),
        PathBuf::from(change["worktree"].as_str().unwrap()),
    )
}

fn saved(fx: &Fx, extra: &[&str], file: &str) -> (String, PathBuf, String) {
    let (id, ws) = started(fx, &fx.path, extra);
    let head = commit(&ws, file, "1\n", file);
    json(&fx.path, &["save", &id], 0);
    (id, ws, head)
}

/// `release/1` with one commit that `main` does not have.
fn release(fx: &Fx) -> String {
    git(&fx.path, &["checkout", "-q", "-b", "release/1"]);
    let tip = commit(&fx.path, "release", "r\n", "On the release");
    git(&fx.path, &["checkout", "-q", "main"]);
    tip
}

fn review(fx: &Fx, agent: &str, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_AGENT", agent)
        .arg("review")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn vote(fx: &Fx, head: &str, vote: &str) {
    let reason = fx.path.join(".git/reason");
    fs::write(&reason, "Reviewed the change.").unwrap();
    let body = reason.to_str().unwrap();
    let vote = format!("Code-Review={vote}");
    review(
        fx,
        "sol-1",
        &["post", "--head", head, "--vote", &vote, "--body-file", body],
    );
}

fn verdict(fx: &Fx, id: &str) -> Value {
    let doc = review(fx, "terra-1", &["status", id]);
    let versions = doc["data"]["items"][0]["patch_sets"].as_array().unwrap();
    versions.last().unwrap()["verdict"].clone()
}

#[test]
fn an_old_record_without_a_known_default_branch_stays_usable() {
    let fx = fixture();
    git(&fx.path, &["branch", "-M", "trunk"]);
    git(&fx.path, &["config", "stw.durableBranches", "trunk"]);
    let (id, ws) = start(&fx.path);
    rewrite(&fx, &id, |facts| {
        without_target(facts);
        facts.retain(|fact| fact["k"] != "follows");
        for fact in facts.iter_mut().filter(|fact| fact["k"] == "base") {
            fact["rev"] = value!("HEAD");
        }
    });
    git(&fx.path, &["config", "--unset", "stw.durableBranches"]);
    assert_eq!(show(&fx, &id)["target"]["ref"], "");
    commit(&ws, "work", "1\n", "work");
    json(&fx.path, &["save", &id], 0);
    review(&fx, "terra-1", &["start", &id]);
    let listed = json(&fx.path, &[], 0);
    assert_eq!(
        listed["data"]["items"].as_array().unwrap().len(),
        1,
        "{listed}"
    );
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 2);
    assert_eq!(refused["error"]["code"], "target-missing", "{refused}");
    git(&fx.path, &["config", "stw.durableBranches", "trunk"]);
    json(&fx.path, &["rebase", &id, "--onto", "trunk"], 0);
    assert_eq!(show(&fx, &id)["target"]["ref"], "refs/heads/trunk");
    json(&fx.path, &["abandon", &id], 0);
}

#[test]
fn undo_takes_the_target_back_with_the_commits_and_redo_brings_it_again() {
    let fx = fixture();
    release(&fx);
    let (id, ws, head) = saved(&fx, &[], "work");
    let (above, _, _) = saved(&fx, &["--base", &head], "above");
    let top_base = reference(&fx, &above, "head");
    let (top, _, _) = saved(&fx, &["--base", &top_base], "top");
    json(&fx.path, &["rebase", &id, "--onto", "release/1"], 0);
    // A Change started after the move did not inherit its target through that operation.
    let moved = reference(&fx, &id, "head");
    let (later, _, _) = saved(&fx, &["--base", &moved], "later");
    let own_meta = reference(&fx, &later, "meta");
    assert_ne!(moved, head);
    for one in [&id, &above, &top] {
        assert_eq!(show(&fx, one)["target"]["ref"], "refs/heads/release/1");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .arg("undo")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    for one in [&id, &above, &top] {
        assert_eq!(show(&fx, one)["target"]["ref"], "refs/heads/main", "{one}");
    }
    assert_eq!(reference(&fx, &later, "meta"), own_meta);
    assert_eq!(show(&fx, &id)["follows"]["value"], "refs/heads/main");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .arg("redo")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    for one in [&id, &above, &top] {
        assert_eq!(
            show(&fx, one)["target"]["ref"],
            "refs/heads/release/1",
            "{one}"
        );
    }
}

#[test]
fn undo_of_the_lower_rebase_keeps_the_target_of_a_change_that_left_the_stack() {
    for same_branch in [false, true] {
        let fx = fixture();
        let first = release(&fx);
        git(&fx.path, &["checkout", "-q", "-b", "release/2"]);
        let tip = commit(&fx.path, "second", "s\n", "On the second release");
        git(&fx.path, &["checkout", "-q", "main"]);
        let (lower, ws, head) = saved(&fx, &[], "lower");
        let (upper, _, _) = saved(&fx, &["--base", &head], "upper");
        json(&fx.path, &["rebase", &lower, "--onto", "release/1"], 0);
        assert_eq!(show(&fx, &upper)["target"]["ref"], "refs/heads/release/1");
        // Restacking directly onto the inherited target severs the link without changing the branch name.
        let (branch, parent) = if same_branch {
            ("refs/heads/release/1", first)
        } else {
            ("refs/heads/release/2", tip)
        };
        json(&fx.path, &["restack", &upper, "--onto", branch], 0);
        let detached = reference(&fx, &upper, "head");
        let meta = reference(&fx, &upper, "meta");
        assert_eq!(
            git(&fx.path, &["rev-parse", &format!("{detached}^")]),
            parent
        );
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&ws)
            .arg("undo")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(show(&fx, &lower)["target"]["ref"], "refs/heads/main");
        assert_eq!(show(&fx, &upper)["target"]["ref"], branch);
        assert_eq!(show(&fx, &upper)["follows"]["value"], branch);
        assert_eq!(reference(&fx, &upper, "head"), detached);
        assert_eq!(reference(&fx, &upper, "meta"), meta);
        let plan = json(&fx.path, &["land", &upper, "--dry-run"], 0);
        assert_eq!(
            plan["data"]["items"][0]["changes"][0]["landing"]["target"], branch,
            "{plan}"
        );
    }
}

#[test]
fn undo_leaves_a_later_target_fact_alone_even_when_the_link_still_points_down() {
    let fx = fixture();
    release(&fx);
    git(&fx.path, &["branch", "release/2"]);
    let (lower, ws, head) = saved(&fx, &[], "lower");
    let (upper, _, _) = saved(&fx, &["--base", &head], "upper");
    json(&fx.path, &["rebase", &lower, "--onto", "release/1"], 0);
    // Replay a record whose target was selected independently after the stack moved.
    rewrite(&fx, &upper, |facts| {
        facts.push(value!({"k": "target", "v": "refs/heads/release/2", "why": "rebase", "at": 1}));
    });
    assert_eq!(show(&fx, &upper)["target"]["ref"], "refs/heads/release/2");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .arg("undo")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(show(&fx, &lower)["target"]["ref"], "refs/heads/main");
    assert_eq!(show(&fx, &upper)["follows"]["value"], lower.as_str());
    assert_eq!(show(&fx, &upper)["target"]["ref"], "refs/heads/release/2");
}

#[test]
fn a_change_above_an_open_one_keeps_its_link_when_nothing_moves() {
    let fx = fixture();
    let (below, _, head) = saved(&fx, &[], "below");
    let (above, _, _) = saved(&fx, &["--base", &head], "above");
    json(&fx.path, &["rebase", &above, "--onto", "main"], 0);
    assert_eq!(show(&fx, &above)["follows"]["value"], below.as_str());
    git(&fx.path, &["branch", "release/1"]);
    let refused = json(&fx.path, &["rebase", &above, "--onto", "release/1"], 2);
    assert_eq!(refused["error"]["code"], "target-differs", "{refused}");
    assert_eq!(show(&fx, &above)["target"]["ref"], "refs/heads/main");
}

#[test]
fn the_changes_above_move_to_the_new_target_with_the_lowest_one() {
    let fx = fixture();
    git(&fx.path, &["branch", "release/1"]);
    let (below, _, head) = saved(&fx, &[], "below");
    let (middle, _, head) = saved(&fx, &["--base", &head], "middle");
    let (top, _, _) = saved(&fx, &["--base", &head], "top");
    json(&fx.path, &["rebase", &below, "--onto", "release/1"], 0);
    for one in [&below, &middle, &top] {
        assert_eq!(
            show(&fx, one)["target"]["ref"],
            "refs/heads/release/1",
            "{one}"
        );
    }
}

#[test]
fn an_old_record_of_a_release_branch_is_rebased_and_landed_there() {
    for own_commit in [false, true] {
        let fx = fixture();
        if own_commit {
            release(&fx);
        } else {
            git(&fx.path, &["branch", "release/1"]);
        }
        let (id, _, _) = saved(&fx, &["--base", "release/1"], "work");
        rewrite(&fx, &id, |facts| {
            without_target(facts);
            facts.retain(|fact| fact["k"] != "follows");
            // what an earlier version recorded when both branches had the base
            if !own_commit {
                facts.push(value!({"k": "follows", "v": "refs/heads/main", "at": 1}));
            }
        });
        assert_eq!(show(&fx, &id)["target"]["ref"], "refs/heads/release/1");
        let other = commit(&fx.path, "other", "o\n", "On main");
        json(&fx.path, &["rebase", &id], 0);
        json(&fx.path, &["restack", &id], 0);
        let head = reference(&fx, &id, "head");
        let holds = git(&fx.path, &["rev-list", &head]);
        assert!(!holds.contains(&other), "{own_commit}: {holds}");
        let planned = json(&fx.path, &["land", &id, "--dry-run"], 0);
        assert_eq!(
            planned["data"]["items"][0]["changes"][0]["landing"]["target"], "refs/heads/release/1",
            "{planned}"
        );
    }
}

#[test]
fn restack_onto_another_durable_branch_changes_the_target() {
    let fx = fixture();
    release(&fx);
    let (id, _, _) = saved(&fx, &[], "work");
    json(&fx.path, &["restack", &id, "--onto", "release/1"], 0);
    assert_eq!(show(&fx, &id)["target"]["ref"], "refs/heads/release/1");
}

#[test]
fn a_damaged_record_of_another_change_does_not_stop_a_new_target() {
    let fx = fixture();
    release(&fx);
    let (other, _, _) = saved(&fx, &[], "other");
    let (id, _, _) = saved(&fx, &[], "work");
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{other}/meta"),
            &head,
        ],
    );
    let out = stw(&fx.path, &["rebase", &id, "--onto", "release/1"]);
    assert!(out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(&other),
        "{out:?}"
    );
    assert_eq!(show(&fx, &id)["target"]["ref"], "refs/heads/release/1");
}

#[test]
fn a_replaced_negative_vote_does_not_come_back_with_a_new_target() {
    let fx = fixture();
    git(&fx.path, &["branch", "release/1"]);
    let (id, _, head) = saved(&fx, &[], "work");
    review(&fx, "terra-1", &["start", &id]);
    vote(&fx, &head, "-1");
    vote(&fx, &head, "+2");
    json(&fx.path, &["rebase", &id, "--onto", "release/1"], 0);
    assert_eq!(verdict(&fx, &id), "no-review");
}

#[test]
fn confirming_an_assumed_target_keeps_the_clear() {
    let fx = fixture();
    let (id, _, head) = saved(&fx, &[], "work");
    review(&fx, "terra-1", &["start", &id]);
    vote(&fx, &head, "+2");
    // an earlier version wrote no target; the one filled in now is later than the vote
    rewrite(&fx, &id, without_target);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    json(&fx.path, &["rebase", &id, "--onto", "main"], 0);
    assert_eq!(verdict(&fx, &id), "clear");
}

#[test]
fn a_carried_clear_does_not_count_for_a_new_target() {
    let fx = fixture();
    git(&fx.path, &["branch", "release/1"]);
    let (id, _, head) = saved(&fx, &[], "work");
    review(&fx, "terra-1", &["start", &id]);
    vote(&fx, &head, "+2");
    commit(&fx.path, "other", "o\n", "On main");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_AGENT", "terra-1")
        .args(["change", "rebase", &id])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_ne!(reference(&fx, &id, "head"), head);
    assert_eq!(verdict(&fx, &id), "clear-carried");
    json(&fx.path, &["rebase", &id, "--onto", "release/1"], 0);
    assert_eq!(verdict(&fx, &id), "no-review");
}

#[test]
fn start_takes_the_target_from_where_one_is() {
    let fx = fixture();
    git(&fx.path, &["checkout", "-q", "-b", "release/1"]);
    let (id, ws) = start(&fx.path);
    assert_eq!(show(&fx, &id)["target"]["ref"], "refs/heads/release/1");
    git(&fx.path, &["checkout", "-q", "main"]);
    let (inside, _) = started(&fx, &ws, &[]);
    assert_eq!(show(&fx, &inside)["target"]["ref"], "refs/heads/release/1");
    let head = commit(&ws, "work", "1\n", "work");
    json(&fx.path, &["save", &id], 0);
    let (above, _) = started(&fx, &fx.path, &["--base", &head]);
    assert_eq!(show(&fx, &above)["target"]["ref"], "refs/heads/release/1");
}

#[test]
fn start_on_a_remote_copy_targets_the_local_branch() {
    let fx = fixture();
    let tip = release(&fx);
    git(
        &fx.path,
        &["update-ref", "refs/remotes/origin/release/1", &tip],
    );
    let (id, _) = started(&fx, &fx.path, &["--base", "origin/release/1"]);
    assert_eq!(show(&fx, &id)["target"]["ref"], "refs/heads/release/1");
}

#[test]
fn a_remote_copy_of_another_branch_proves_nothing() {
    let fx = fixture();
    let (id, _, head) = saved(&fx, &[], "work");
    git(
        &fx.path,
        &["update-ref", "refs/remotes/origin/other", &head],
    );
    let refused = json(&fx.path, &["land", &id, "--into", "origin/other"], 2);
    assert_eq!(refused["error"]["code"], "target-differs", "{refused}");
}

#[test]
fn land_refusal_preserves_the_named_target_in_rebase_hint() {
    let fx = fixture();
    let (id, _, _) = saved(&fx, &[], "work");
    for branch in ["release/owner's", "release/branch'xy'z", "release/cost$USD"] {
        git(&fx.path, &["branch", branch]);
        let target = format!("refs/heads/{branch}");
        let refused = json(&fx.path, &["land", &id, "--into", &target, "--dry-run"], 2);
        assert_eq!(refused["writes"], serde_json::json!([]), "{refused}");
        assert_eq!(refused["error"]["code"], "target-differs", "{refused}");
        let command = refused["error"]["next"][0]["command"].as_str().unwrap();
        let output = Command::new("sh")
            .args(["-c", &format!("set -- {command}; printf %s \"$6\"")])
            .output()
            .unwrap();
        assert!(output.status.success(), "{command}");
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            branch,
            "{command}"
        );
    }
}

#[test]
fn rebase_and_removed_follows_hints_preserve_branch_words() {
    let fx = fixture();
    let (id, _, _) = saved(&fx, &[], "work");
    commit(&fx.path, "upstream", "upstream\n", "upstream");
    for branch in ["release/owner's", "release/branch'xy'z", "release/cost$USD"] {
        git(&fx.path, &["branch", branch]);
        let target = format!("refs/heads/{branch}");
        let planned = json(
            &fx.path,
            &["rebase", &id, "--onto", &target, "--dry-run"],
            0,
        );
        let removed = json(&fx.path, &["set", &id, "--follows", branch], 2);
        assert_eq!(removed["error"]["code"], "removed-follows", "{removed}");
        for (command, expected) in [
            (
                planned["next"][0]["command"].as_str().unwrap(),
                target.as_str(),
            ),
            (
                removed["error"]["next"][0]["command"].as_str().unwrap(),
                branch,
            ),
        ] {
            let output = Command::new("sh")
                .args(["-c", &format!("set -- {command}; printf %s \"$6\"")])
                .env("USD", "wrong-expanded")
                .output()
                .unwrap();
            assert!(output.status.success(), "{command}");
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                expected,
                "{command}"
            );
        }
    }
    let removed = json(&fx.path, &["set", &id, "--follows", ""], 2);
    assert!(removed["error"]["next"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with("--onto ID|BRANCH"));
}
