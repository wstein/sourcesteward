//! `stw change absorb`: the staged changes are folded into the commits of the current change only.
use super::change::start_on;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::change::{commit, fixture, git, json, start, stw};
use crate::common::Fx;

const TEN: &str = "l01\nl02\nl03\nl04\nl05\nl06\nl07\nl08\nl09\nl10\n";

fn with_line(text: &str, n: usize, new: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    lines[n - 1] = new;
    lines.join("\n") + "\n"
}

/// `f` has ten lines, line 5 changed by a second commit of main (both before the change starts), then the change
/// starts and edits line 3 (`own1`) and line 8 (`own2`) in two commits. Returns (fixture, id, worktree, text at HEAD).
fn two_commit_change() -> (Fx, String, PathBuf, String) {
    let fx = fixture();
    commit(&fx.path, "f", TEN, "main: f");
    let text = with_line(TEN, 5, "l05 by main");
    commit(&fx.path, "f", &text, "main: line 5");
    let (id, ws) = start(&fx.path);
    let text = with_line(&text, 3, "l03 by own1");
    commit(&ws, "f", &text, "own1");
    let text = with_line(&text, 8, "l08 by own2");
    commit(&ws, "f", &text, "own2");
    json(&fx.path, &["save", &id], 0);
    (fx, id, ws, text)
}

fn stage(ws: &Path, file: &str, content: &str) {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["add", file]);
}

fn plan(ws: &Path, extra: &[&str]) -> Value {
    let mut args = vec!["absorb", "--plan"];
    args.extend_from_slice(extra);
    json(ws, &args, 0)
}

fn hunk<'a>(doc: &'a Value, line: i64) -> &'a Value {
    doc["hunks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["old"]["start"] == line)
        .unwrap_or_else(|| panic!("no hunk at line {line}: {doc}"))
}

#[test]
fn a_damaged_unrelated_change_is_named_and_does_not_stop_absorb() {
    let (fx, _id, ws, text) = two_commit_change();
    let (other, _) = start(&fx.path);
    let oid = git(&fx.path, &["hash-object", "-w", "f"]);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{other}/meta"),
            &oid,
        ],
    );
    stage(&ws, "f", &with_line(&text, 3, "l03 folded"));
    let doc = plan(&ws, &[]);
    assert_eq!(doc["summary"]["absorbed"], 1, "{doc}");
    assert!(doc["warnings"].to_string().contains(&other), "{doc}");
}

#[test]
fn a_damaged_sibling_can_be_skipped_whether_open_or_abandoned() {
    for abandon in [false, true] {
        let (fx, _id, ws, text) = two_commit_change();
        let (other, side) = start(&fx.path);
        commit(&side, "sibling", "other", "work on another branch");
        json(&fx.path, &["save", &other], 0);
        let namespace = if abandon {
            json(&fx.path, &["abandon", &other, "--discard"], 0);
            "recovery"
        } else {
            "changes"
        };
        let name = format!("refs/stw/{namespace}/{other}/meta");
        let blob = git(&fx.path, &["hash-object", "-w", "f"]);
        git(&fx.path, &["update-ref", &name, &blob]);
        stage(&ws, "f", &with_line(&text, 3, "l03 folded"));
        let doc = plan(&ws, &[]);
        assert_eq!(doc["summary"]["absorbed"], 1, "{doc}");
        assert!(doc["warnings"].to_string().contains(&other), "{doc}");
    }
}

#[test]
fn a_damaged_record_without_a_head_cannot_be_proved_outside_the_stack() {
    let (fx, _id, ws, text) = two_commit_change();
    let (other, _) = start(&fx.path);
    let head = format!("refs/stw/changes/{other}/head");
    git(&fx.path, &["update-ref", "-d", &head]);
    assert_unreadable_sibling(&ws, &text, &other);
}

#[test]
fn a_shallow_history_cannot_rule_out_a_damaged_sibling() {
    let (fx, _id, ws, text) = two_commit_change();
    let (other, _) = start(&fx.path);
    let blob = git(&fx.path, &["hash-object", "-w", "f"]);
    let meta = format!("refs/stw/changes/{other}/meta");
    git(&fx.path, &["update-ref", &meta, &blob]);
    // The boundary is below the stack so the worktree itself has a complete range.
    let boundary = git(&fx.path, &["rev-parse", "main^"]);
    fs::write(fx.path.join(".git/shallow"), format!("{boundary}\n")).unwrap();
    assert_unreadable_sibling(&ws, &text, &other);
}

fn assert_unreadable_sibling(ws: &Path, text: &str, other: &str) {
    stage(ws, "f", &with_line(text, 3, "l03 folded"));
    let doc = json(ws, &["absorb", "--plan"], 1);
    assert_eq!(doc["error"]["code"], "unreadable-record", "{doc}");
    assert!(
        doc["error"]["message"].as_str().unwrap().contains(other),
        "{doc}"
    );
}

#[test]
fn a_damaged_record_holding_the_stack_tip_stops_absorb() {
    damaged_holder_stops_absorb("head");
}

#[test]
fn a_damaged_record_with_a_predecessor_holding_the_stack_stops_absorb() {
    damaged_holder_stops_absorb("pred/1");
}

fn damaged_holder_stops_absorb(suffix: &str) {
    let (fx, _id, ws, text) = two_commit_change();
    let (other, _) = start(&fx.path);
    let name = format!("refs/stw/changes/{other}");
    let held = if suffix == "head" { "HEAD" } else { "HEAD^" };
    let tip = git(&ws, &["rev-parse", held]);
    let blob = git(&fx.path, &["hash-object", "-w", "f"]);
    git(&fx.path, &["update-ref", &format!("{name}/{suffix}"), &tip]);
    git(&fx.path, &["update-ref", &format!("{name}/meta"), &blob]);
    stage(&ws, "f", &with_line(&text, 3, "l03 folded"));
    let doc = json(&ws, &["absorb", "--plan"], 1);
    assert_eq!(doc["error"]["code"], "unreadable-record", "{doc}");
    assert!(
        doc["error"]["message"].to_string().contains(&other),
        "{doc}"
    );
}

#[test]
fn the_stack_is_the_commits_of_the_change_and_no_more() {
    let (_fx, id, ws, text) = two_commit_change();
    stage(&ws, "f", &with_line(&text, 3, "l03 again"));
    let doc = plan(&ws, &[]);
    assert_eq!(doc["command"], "change absorb", "{doc}");
    assert_eq!(doc["mode"], "plan", "{doc}");
    assert_eq!(doc["change"], id.as_str(), "{doc}");
    let stack: Vec<&str> = doc["stack"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["subject"].as_str().unwrap())
        .collect();
    assert_eq!(stack, ["own2", "own1"], "{doc}");
    assert_eq!(doc["stack_end"], "base", "{doc}");
    let h = hunk(&doc, 3);
    assert_eq!(h["assignment"], "absorbed", "{doc}");
    assert_eq!(h["target"]["subject"], "own1", "{doc}");
    assert!(doc["max_stack"].is_null(), "{doc}");
    assert_eq!(doc["effects"]["writes"].as_array().unwrap().len(), 0);
}

#[test]
fn a_hunk_of_a_commit_below_the_base_is_outside_the_change_and_skipped() {
    let (_fx, _id, ws, text) = two_commit_change();
    // line 5 comes from the last commit of main, which no remote contains: `stw absorb` would take it
    stage(&ws, "f", &with_line(&text, 5, "l05 again"));
    let doc = plan(&ws, &[]);
    let h = hunk(&doc, 5);
    assert_eq!(h["assignment"], "skipped", "{doc}");
    assert_eq!(h["reason"], "outside-change", "{doc}");
    assert_eq!(doc["summary"]["absorbed"], 0, "{doc}");
    let out = stw(
        &ws,
        &[
            "absorb",
            "--apply",
            "--plan-sum",
            doc["plan_sum"].as_str().unwrap(),
            "--json",
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err["error"]["code"], "nothing-to-apply", "{err}");
}

#[test]
fn a_hunk_between_a_line_of_the_change_and_one_below_it_is_not_folded() {
    let (_fx, _id, ws, text) = two_commit_change();
    // one hunk over line 3 (own1) and line 5 (main): its lines come from two commits, one of them outside
    let both = with_line(&with_line(&text, 3, "x3"), 4, "x4");
    let both = with_line(&both, 5, "x5");
    stage(&ws, "f", &both);
    let doc = plan(&ws, &[]);
    assert_eq!(doc["summary"]["absorbed"], 0, "{doc}");
    assert_eq!(hunk(&doc, 3)["reason"], "outside-change", "{doc}");
}

#[test]
fn apply_rewrites_only_the_commits_of_the_change_and_moves_the_worktree_head() {
    let (fx, id, ws, text) = two_commit_change();
    let base = git(&ws, &["rev-parse", "HEAD~2"]);
    let before = git(&ws, &["rev-parse", "HEAD"]);
    let new = with_line(&with_line(&text, 3, "l03 folded"), 8, "l08 folded");
    stage(&ws, "f", &new);
    let doc = plan(&ws, &[]);
    assert_eq!(doc["summary"]["absorbed"], 2, "{doc}");
    let sum = doc["plan_sum"].as_str().unwrap().to_string();
    let done = json(&ws, &["absorb", "--apply", "--plan-sum", &sum], 0);
    assert_eq!(done["outcome"], "done", "{done}");
    assert_eq!(done["old_head"], before.as_str(), "{done}");
    let after = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(done["new_head"], after.as_str(), "{done}");
    assert_ne!(after, before);
    assert_eq!(git(&ws, &["rev-parse", "HEAD~2"]), base, "the base is kept");
    assert_eq!(
        git(&ws, &["log", "--format=%s", &format!("{base}..HEAD")]),
        "own2\nown1"
    );
    assert_eq!(git(&ws, &["show", "HEAD:f"]), new.trim_end());
    assert!(
        git(&ws, &["show", "HEAD~1:f"]).contains("l03 folded"),
        "own1 holds line 3"
    );
    assert!(git(&ws, &["status", "--porcelain"]).is_empty());
    assert!(
        done["next"]
            .to_string()
            .contains(&format!("stw change save {id}")),
        "{done}"
    );
    // the record is untouched until `stw change save`
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["head"], before.as_str(), "{shown}");
    assert_eq!(
        shown["data"]["change"]["unsaved"]["head"],
        after.as_str(),
        "{shown}"
    );
    let backup = done["backup_ref"].as_str().unwrap();
    assert_eq!(git(&ws, &["rev-parse", backup]), before);
    let text = stw(&ws, &["absorb"]);
    assert_eq!(text.status.code(), Some(2), "nothing is staged any more");
}

#[test]
fn a_wrong_checksum_and_a_missing_one_write_nothing() {
    let (_fx, _id, ws, text) = two_commit_change();
    let before = git(&ws, &["rev-parse", "HEAD"]);
    stage(&ws, "f", &with_line(&text, 3, "l03 folded"));
    let missing = json(&ws, &["absorb", "--apply"], 2);
    assert_eq!(missing["error"]["code"], "plan-sum-required", "{missing}");
    let sum = "a".repeat(64);
    let wrong = json(&ws, &["absorb", "--apply", "--plan-sum", &sum], 2);
    assert_eq!(wrong["error"]["code"], "plan-sum-mismatch", "{wrong}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), before);
    assert!(git(&ws, &["for-each-ref", "refs/stw/backup"]).is_empty());
}

/// A repository whose branch `topic` holds two commits of the user above `main`.
fn topic() -> (Fx, String) {
    let fx = fixture();
    commit(&fx.path, "f", TEN, "main: f");
    git(&fx.path, &["switch", "-q", "-c", "topic"]);
    let text = with_line(TEN, 3, "l03 by one");
    commit(&fx.path, "f", &text, "one");
    let text = with_line(&text, 8, "l08 by two");
    commit(&fx.path, "f", &text, "two");
    (fx, text)
}

fn state(dir: &Path) -> String {
    git(dir, &["for-each-ref"]) + &git(dir, &["ls-files", "-s"]) + &git(dir, &["rev-parse", "HEAD"])
}

fn refused(dir: &Path, args: &[&str], code: &str, exit: i32) -> Value {
    let before = state(dir);
    let doc = json(dir, args, exit);
    assert_eq!(doc["error"]["code"], code, "{doc}");
    assert_eq!(
        doc["outcome"],
        if code == "apply-failed" {
            "failed"
        } else {
            "refused"
        },
        "{doc}"
    );
    assert_eq!(state(dir), before, "{args:?} changed the repository");
    doc
}

#[test]
fn on_a_topic_branch_without_a_change_it_folds_into_the_own_unpublished_commits() {
    let (fx, text) = topic();
    let main = git(&fx.path, &["rev-parse", "main"]);
    let new = with_line(&text, 3, "l03 folded");
    stage(&fx.path, "f", &new);
    let doc = plan(&fx.path, &[]);
    assert_eq!(doc["command"], "change absorb", "{doc}");
    assert_eq!(
        (&doc["branch"], &doc["stack_end"]),
        (&Value::from("topic"), &Value::from("branch")),
        "{doc}"
    );
    assert!(doc["change"].is_null(), "{doc}");
    assert_eq!(doc["max_stack"], 10, "{doc}");
    assert_eq!(hunk(&doc, 3)["target"]["subject"], "one", "{doc}");
    let sum = doc["plan_sum"].as_str().unwrap().to_string();
    assert_eq!(
        doc["next"][0]["command"],
        format!("stw change absorb --apply --plan-sum {sum}"),
        "{doc}"
    );
    let before = git(&fx.path, &["rev-parse", "HEAD"]);
    let done = json(&fx.path, &["absorb", "--apply", "--plan-sum", &sum], 0);
    assert_eq!(done["outcome"], "done", "{done}");
    assert_eq!(done["writes"], serde_json::json!(["local-ref"]), "{done}");
    assert_eq!(git(&fx.path, &["symbolic-ref", "HEAD"]), "refs/heads/topic");
    assert_eq!(git(&fx.path, &["rev-parse", "main"]), main);
    assert_eq!(git(&fx.path, &["show", "HEAD:f"]), new.trim_end());
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", done["backup_ref"].as_str().unwrap()]
        ),
        before
    );
}

#[test]
fn a_base_below_the_default_branch_does_not_make_its_commits_targets() {
    let (fx, text) = topic();
    stage(&fx.path, "f", &with_line(&text, 3, "l03 folded"));
    let root = git(&fx.path, &["rev-list", "--max-parents=0", "HEAD"]);
    let doc = plan(&fx.path, &["--base", &root]);
    let stack: Vec<&str> = doc["stack"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["subject"].as_str().unwrap())
        .collect();
    assert_eq!(stack, ["two", "one"], "{doc}");
    assert_eq!(doc["stack_end"], "branch", "{doc}");
    let sum = doc["plan_sum"].as_str().unwrap();
    assert_eq!(
        doc["next"][0]["command"],
        format!("stw change absorb --base {root} --apply --plan-sum {sum}"),
        "{doc}"
    );
}

#[test]
fn on_the_default_branch_it_refuses() {
    let (fx, _text) = topic();
    git(&fx.path, &["switch", "-q", "main"]);
    stage(&fx.path, "f", &with_line(TEN, 3, "x"));
    refused(&fx.path, &["absorb"], "default-branch", 2);
    refused(
        &fx.path,
        &["absorb", "--apply", "--plan-sum", &"a".repeat(64)],
        "default-branch",
        2,
    );
    for name in ["master", "Main"] {
        git(&fx.path, &["switch", "-q", "-c", "tmp"]);
        git(&fx.path, &["branch", "-q", "-M", "main", "old"]);
        git(&fx.path, &["branch", "-q", "-m", "tmp", name]);
        refused(&fx.path, &["absorb"], "default-branch", 2);
        git(&fx.path, &["branch", "-q", "-m", name, "tmp"]);
        git(&fx.path, &["branch", "-q", "-m", "old", "main"]);
        git(&fx.path, &["switch", "-q", "main"]);
        git(&fx.path, &["branch", "-q", "-D", "tmp"]);
    }
}

#[test]
fn on_the_branch_that_origin_names_as_default_it_refuses() {
    let (fx, text) = topic();
    git(
        &fx.path,
        &["update-ref", "refs/remotes/origin/topic", "main"],
    );
    git(
        &fx.path,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/topic",
        ],
    );
    stage(&fx.path, "f", &with_line(&text, 3, "x"));
    refused(&fx.path, &["absorb"], "default-branch", 2);
}

#[test]
fn a_branch_that_is_an_alias_of_the_default_branch_is_refused() {
    let (fx, _text) = topic();
    git(
        &fx.path,
        &["symbolic-ref", "refs/heads/alias", "refs/heads/main"],
    );
    git(&fx.path, &["symbolic-ref", "HEAD", "refs/heads/alias"]);
    refused(&fx.path, &["absorb"], "default-branch", 2);
}

/// A Change from `main` with one commit of `f`, saved and landed into the new branch `target`.
fn landed_into(target: &str) -> (Fx, String) {
    let fx = fixture();
    commit(&fx.path, "f", TEN, "main: f");
    git(&fx.path, &["branch", target]);
    let (id, ws) = start_on(&fx.path, target);
    let text = with_line(TEN, 3, "l03 landed");
    commit(&ws, "f", &text, "landed work");
    json(&fx.path, &["save", &id], 0);
    let doc = json(&fx.path, &["land", &id, "--into", target], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    (fx, text)
}

#[test]
fn a_branch_that_changes_land_in_is_refused() {
    for target in ["trunk", "rel"] {
        let (fx, text) = landed_into(target);
        git(&fx.path, &["switch", "-q", target]);
        stage(&fx.path, "f", &with_line(&text, 3, "l03 again"));
        refused(&fx.path, &["absorb"], "landing-target", 2);
        refused(&fx.path, &["absorb", "--base", "main"], "landing-target", 2);
    }
}

#[test]
fn a_landed_commit_is_no_target_on_another_branch() {
    let (fx, text) = landed_into("rel");
    git(&fx.path, &["switch", "-q", "-c", "topic", "rel"]);
    git(&fx.path, &["branch", "-q", "-D", "rel"]);
    stage(&fx.path, "f", &with_line(&text, 3, "l03 again"));
    let root = git(&fx.path, &["rev-list", "--max-parents=0", "HEAD"]);
    for args in [&[][..], &["--base", &root][..]] {
        let doc = plan(&fx.path, args);
        assert_eq!(doc["summary"]["absorbed"], 0, "{doc}");
        assert_eq!(doc["stack"].as_array().unwrap().len(), 0, "{doc}");
    }
}

#[test]
fn the_default_branch_of_a_clone_with_another_remote_name_is_refused() {
    let (fx, _text) = topic();
    git(&fx.path, &["switch", "-q", "-c", "trunk", "main"]);
    let other = fx.path.join(".worktrees/clone");
    git(
        &fx.path,
        &[
            "clone",
            "-q",
            "-o",
            "upstream",
            "--single-branch",
            "--branch",
            "trunk",
            fx.path.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    // Git 2.56 writes no remote HEAD for `--single-branch --branch`, so it is set here.
    git(&other, &["remote", "set-head", "upstream", "trunk"]);
    git(&other, &["config", "user.name", "T"]);
    git(&other, &["config", "user.email", "t@example.com"]);
    commit(&other, "f", &with_line(TEN, 3, "l03 by one"), "one");
    stage(&other, "f", &with_line(TEN, 3, "x"));
    refused(&other, &["absorb"], "default-branch", 2);
}

#[test]
fn a_topic_branch_pushed_to_a_remote_without_head_is_not_a_default_branch() {
    let (fx, text) = topic();
    git(
        &fx.path,
        &["remote", "add", "fork", "/nonexistent/fork.git"],
    );
    // the only branch of the remote is this topic branch, and its two commits are not on it yet
    git(&fx.path, &["update-ref", "refs/remotes/fork/topic", "main"]);
    stage(&fx.path, "f", &with_line(&text, 3, "l03 folded"));
    let doc = plan(&fx.path, &[]);
    assert_eq!(doc["summary"]["absorbed"], 1, "{doc}");
}

#[test]
fn the_configured_default_branch_is_refused() {
    let (fx, text) = topic();
    git(&fx.path, &["config", "init.defaultBranch", "topic"]);
    stage(&fx.path, "f", &with_line(&text, 3, "x"));
    refused(&fx.path, &["absorb"], "default-branch", 2);
}

#[test]
fn a_reopened_change_keeps_its_landed_commits() {
    let fx = fixture();
    commit(&fx.path, "f", TEN, "main: f");
    let (id, ws) = start(&fx.path);
    let text = with_line(TEN, 3, "l03 landed");
    commit(&ws, "f", &text, "landed work");
    json(&fx.path, &["save", &id], 0);
    json(&fx.path, &["land", &id], 0);
    json(&fx.path, &["reopen", &id], 0);
    let next = with_line(&text, 8, "l08 after reopen");
    commit(&ws, "f", &next, "new work");
    let both = with_line(&with_line(&next, 3, "l03 again"), 8, "l08 again");
    stage(&ws, "f", &both);
    let doc = plan(&ws, &[]);
    assert_eq!(doc["stack"].as_array().unwrap().len(), 1, "{doc}");
    assert_eq!(doc["summary"]["absorbed"], 1, "{doc}");
    assert_eq!(hunk(&doc, 3)["assignment"], "skipped", "{doc}");
}

#[test]
fn a_git_operation_on_a_topic_branch_is_refused() {
    for (command, marker) in [
        (
            &["merge", "--no-commit", "--no-ff", "-q", "side"][..],
            "MERGE_HEAD",
        ),
        (&["cherry-pick", "side"][..], "CHERRY_PICK_HEAD"),
        (&["revert", "--no-commit", "HEAD"][..], "REVERT_HEAD"),
    ] {
        let (fx, text) = topic();
        git(&fx.path, &["switch", "-q", "-c", "side", "main"]);
        commit(&fx.path, "g", "side\n", "side");
        git(&fx.path, &["switch", "-q", "topic"]);
        if marker == "CHERRY_PICK_HEAD" {
            commit(&fx.path, "g", "topic\n", "topic: g");
            let out = std::process::Command::new("git")
                .current_dir(&fx.path)
                .args(command)
                .output()
                .unwrap();
            assert!(!out.status.success(), "a conflict: {out:?}");
            fs::write(fx.path.join("g"), "both\n").unwrap();
            git(&fx.path, &["add", "g"]);
        } else {
            git(&fx.path, command);
        }
        assert!(fx.path.join(".git").join(marker).exists(), "{marker}");
        stage(&fx.path, "f", &with_line(&text, 3, "x"));
        let doc = refused(&fx.path, &["absorb"], "operation-in-progress", 2);
        assert!(
            doc["error"]["message"].as_str().unwrap().contains(marker),
            "{doc}"
        );
    }
}

#[test]
fn a_fold_that_conflicts_with_a_later_commit_moves_nothing() {
    let fx = fixture();
    // without a text merge for `f`, two commits that change it conflict, however far apart the lines are
    commit(&fx.path, ".gitattributes", "f -merge\n", "main: attributes");
    commit(&fx.path, "f", TEN, "main: f");
    git(&fx.path, &["switch", "-q", "-c", "topic"]);
    let text = with_line(TEN, 3, "l03 by one");
    commit(&fx.path, "f", &text, "one");
    let text = with_line(&text, 8, "l08 by two");
    commit(&fx.path, "f", &text, "two");
    stage(&fx.path, "f", &with_line(&text, 3, "l03 folded"));
    let doc = plan(&fx.path, &[]);
    assert_eq!(hunk(&doc, 3)["target"]["subject"], "one", "{doc}");
    let sum = doc["plan_sum"].as_str().unwrap();
    let doc = refused(
        &fx.path,
        &["absorb", "--apply", "--plan-sum", sum],
        "apply-failed",
        1,
    );
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("conflicted"),
        "{doc}"
    );
}

#[test]
fn a_detached_head_outside_a_change_is_refused() {
    let (fx, text) = topic();
    git(&fx.path, &["switch", "-q", "--detach"]);
    stage(&fx.path, "f", &with_line(&text, 3, "x"));
    let doc = refused(&fx.path, &["absorb"], "detached-head", 2);
    assert!(
        doc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("worktree of a change"),
        "{doc}"
    );
}

#[test]
fn a_closed_change_is_refused() {
    let (fx, id, ws, _text) = two_commit_change();
    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    let marker = fs::read(admin.join("stw-change-marker")).unwrap();
    json(&fx.path, &["abandon", &id, "--discard"], 0);
    let other = fx.path.join(".worktrees/left");
    git(
        &fx.path,
        &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
    );
    let admin = PathBuf::from(git(&other, &["rev-parse", "--absolute-git-dir"]));
    fs::write(admin.join("stw-change-marker"), marker).unwrap();
    let doc = json(&other, &["absorb"], 2);
    assert_eq!(doc["error"]["code"], "change-closed", "{doc}");
}

#[test]
fn base_and_max_stack_are_refused_in_the_worktree_of_a_change() {
    let (_fx, _id, ws, _text) = two_commit_change();
    for flag in [&["--base", "HEAD~1"][..], &["--max-stack", "3"][..]] {
        let mut args = vec!["absorb"];
        args.extend_from_slice(flag);
        let doc = refused(&ws, &args, "usage", 2);
        assert!(
            doc["error"]["message"]
                .as_str()
                .unwrap()
                .contains("branch without a change"),
            "{doc}"
        );
    }
}

#[test]
fn the_top_level_command_is_removed_and_changes_nothing() {
    let (fx, text) = topic();
    stage(&fx.path, "f", &with_line(&text, 3, "x"));
    let before = state(&fx.path);
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args(args)
            .output()
            .unwrap()
    };
    for args in [
        &["absorb"][..],
        &["absorb", "--plan"],
        &["absorb", "--apply", "--plan-sum", "a"],
        &["absorb", "--base=main", "--max-stack", "3"],
        &["absorb", "--help"],
    ] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("command-removed") && err.contains("stw change absorb"),
            "{err}"
        );
    }
    let out = run(&["absorb", "--apply", "--json"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["command"], "absorb", "{doc}");
    assert_eq!(doc["error"]["code"], "command-removed", "{doc}");
    assert_eq!(doc["error"]["next"], "stw change absorb", "{doc}");
    assert_eq!(state(&fx.path), before);
    let help = run(&["--help"]);
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(
        !help.lines().any(|l| l.trim_start().starts_with("absorb ")),
        "{help}"
    );
}

#[test]
fn unsaved_commits_of_the_worktree_are_part_of_the_stack() {
    let (_fx, _id, ws, text) = two_commit_change();
    let text = with_line(&text, 9, "l09 by own3");
    commit(&ws, "f", &text, "own3");
    stage(&ws, "f", &with_line(&text, 9, "l09 folded"));
    let doc = plan(&ws, &[]);
    assert_eq!(doc["summary"]["absorbed"], 1, "{doc}");
    assert_eq!(hunk(&doc, 9)["target"]["subject"], "own3", "{doc}");
}

#[test]
fn a_base_that_is_no_ancestor_of_head_names_the_save_command() {
    let (_fx, id, ws, _text) = two_commit_change();
    let root = git(&ws, &["rev-list", "--max-parents=0", "HEAD"]);
    git(&ws, &["reset", "-q", "--hard", &root]);
    stage(&ws, "a", "a\nb\n");
    let doc = json(&ws, &["absorb"], 2);
    assert_eq!(doc["error"]["code"], "base-not-ancestor", "{doc}");
    let message = doc["error"]["message"].as_str().unwrap();
    assert!(message.contains(&id), "{doc}");
    assert!(message.contains("stw change save --base"), "{doc}");
}

/// The edges of the record, newest last.
fn edges(fx: &Fx, id: &str) -> Vec<Value> {
    super::change::record(fx, id)["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|fact| fact["k"] == "edge")
        .cloned()
        .collect()
}

fn fold(ws: &Path, content: &str) -> Value {
    stage(ws, "f", content);
    let sum = plan(ws, &[])["plan_sum"].as_str().unwrap().to_string();
    json(ws, &["absorb", "--apply", "--plan-sum", &sum], 0)
}

#[test]
fn save_after_a_fold_replaces_the_old_head_and_leaves_one_work_head() {
    let (fx, id, ws, text) = two_commit_change();
    let before = git(&ws, &["rev-parse", "HEAD"]);
    let done = fold(&ws, &with_line(&text, 3, "l03 folded"));
    let after = done["new_head"].as_str().unwrap();
    let saved = json(&ws, &["save"], 0);
    assert_eq!(saved["outcome"], "done", "{saved}");
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["after"], after,
        "{saved}"
    );
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"].get("unsaved"),
        Some(&serde_json::Value::Null),
        "{shown}"
    );
    let last = edges(&fx, &id).pop().unwrap();
    assert_eq!(last["old"], before.as_str(), "{last}");
    assert_eq!(last["new"], after, "{last}");
    assert_eq!(last["origin"], "work", "{last}");
    assert_eq!(last["supersedes"], true, "{last}");
    let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{landed}");
}

#[test]
fn a_fold_into_an_unsaved_commit_leaves_no_second_work_head() {
    let (fx, id, ws, text) = two_commit_change();
    let text = with_line(&text, 9, "l09 by own3");
    let unsaved = commit(&ws, "f", &text, "own3");
    let done = fold(&ws, &with_line(&text, 9, "l09 folded"));
    let after = done["new_head"].as_str().unwrap();
    let saved = json(&ws, &["save"], 0);
    assert_eq!(
        saved["data"]["items"][0]["changes"][0]["after"], after,
        "{saved}"
    );
    let kept = json(&fx.path, &["show", &id], 0)["data"]["change"]["patch_sets"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .skip(1)
        .rev()
        .map(|ps| ps["head"].clone())
        .collect::<serde_json::Value>()
        .to_string();
    assert!(
        !kept.contains(&unsaved),
        "the unsaved commit is replaced: {kept}"
    );
    let landed = json(&fx.path, &["land", &id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{landed}");
}

fn current(ws: &Path) -> String {
    fs::read_to_string(ws.join("f")).unwrap()
}

fn land_plans(fx: &Fx, id: &str) {
    let landed = json(&fx.path, &["land", id, "--dry-run"], 0);
    assert_eq!(landed["outcome"], "planned", "{landed}");
}

#[test]
fn two_folds_and_one_save_leave_one_work_head() {
    let (fx, id, ws, text) = two_commit_change();
    fold(&ws, &with_line(&text, 3, "l03 first"));
    fold(&ws, &with_line(&current(&ws), 8, "l08 second"));
    let saved = json(&ws, &["save"], 0);
    assert_eq!(saved["outcome"], "done", "{saved}");
    land_plans(&fx, &id);
}

#[test]
fn a_fold_then_a_commit_then_one_save_leave_one_work_head() {
    let (fx, id, ws, text) = two_commit_change();
    fold(&ws, &with_line(&text, 3, "l03 first"));
    commit(
        &ws,
        "f",
        &with_line(&current(&ws), 9, "l09 by own3"),
        "own3",
    );
    json(&ws, &["save"], 0);
    land_plans(&fx, &id);
}

#[test]
fn a_fold_a_commit_and_a_second_fold_then_one_save_leave_one_work_head() {
    let (fx, id, ws, text) = two_commit_change();
    fold(&ws, &with_line(&text, 3, "l03 first"));
    commit(
        &ws,
        "f",
        &with_line(&current(&ws), 9, "l09 by own3"),
        "own3",
    );
    fold(&ws, &with_line(&current(&ws), 8, "l08 second"));
    json(&ws, &["save"], 0);
    land_plans(&fx, &id);
}

#[test]
fn a_save_between_the_folds_and_a_commit_before_the_fold_stay_one_head() {
    let (fx, id, ws, text) = two_commit_change();
    fold(&ws, &with_line(&text, 3, "l03 first"));
    json(&ws, &["save"], 0);
    fold(&ws, &with_line(&current(&ws), 8, "l08 second"));
    json(&ws, &["save"], 0);
    commit(
        &ws,
        "f",
        &with_line(&current(&ws), 9, "l09 by own3"),
        "own3",
    );
    fold(&ws, &with_line(&current(&ws), 9, "l09 folded"));
    json(&ws, &["save"], 0);
    land_plans(&fx, &id);
}

// --- rebase and fold in either order -------------------------------------------------------------------------------

/// A commit of the change with its `Stw-Id` (`save --base` needs it).
fn own(ws: &Path, file: &str, content: &str, message: &str) {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["add", "-N", "."]);
    json(ws, &["commit", "-m", message], 0);
}

/// Like `two_commit_change`, with the trailers; main edits line 3 afterwards when `conflict` is set, else a new file.
/// Returns (fixture, id, worktree, the new tip of main, text at HEAD).
fn rebasable(conflict: bool) -> (Fx, String, PathBuf, String, String) {
    let fx = fixture();
    commit(&fx.path, "f", TEN, "main: f");
    let (id, ws) = start(&fx.path);
    let text = with_line(TEN, 3, "l03 by own1");
    own(&ws, "f", &text, "own1");
    let text = with_line(&text, 8, "l08 by own2");
    own(&ws, "f", &text, "own2");
    json(&ws, &["save"], 0);
    let onto = if conflict {
        commit(
            &fx.path,
            "f",
            &with_line(TEN, 3, "l03 by main"),
            "main: line 3",
        )
    } else {
        commit(&fx.path, "g", "g\n", "main: g")
    };
    (fx, id, ws, onto, text)
}

/// `git rebase onto`; a conflict in `f` is resolved with `resolved`.
fn rebase(ws: &Path, onto: &str, resolved: Option<&str>) {
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .current_dir(ws)
            .env("GIT_EDITOR", "true")
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&["rebase", onto]);
    if let Some(resolved) = resolved {
        assert!(!out.status.success(), "the rebase must conflict: {out:?}");
        fs::write(ws.join("f"), resolved).unwrap();
        git(ws, &["add", "f"]);
        let out = run(&["rebase", "--continue"]);
        assert!(out.status.success(), "{out:?}");
    } else {
        assert!(out.status.success(), "{out:?}");
    }
}

fn saved_and_landable(fx: &Fx, ws: &Path, id: &str, onto: &str) {
    json(ws, &["save", "--base", onto], 0);
    let shown = json(&fx.path, &["show", id], 0);
    assert!(
        shown["data"]["change"]["unsaved"]["head"].is_null(),
        "{shown}"
    );
    land_plans(fx, id);
}

#[test]
fn a_rebase_then_a_fold_then_save_base_leave_one_work_head() {
    let (fx, id, ws, onto, text) = rebasable(false);
    rebase(&ws, &onto, None);
    fold(&ws, &with_line(&text, 3, "l03 folded"));
    saved_and_landable(&fx, &ws, &id, &onto);
}

#[test]
fn a_rebase_with_conflicts_then_a_fold_then_save_base_leave_one_work_head() {
    let (fx, id, ws, onto, text) = rebasable(true);
    rebase(&ws, &onto, Some(&with_line(TEN, 3, "l03 merged")));
    let merged = with_line(&text, 3, "l03 merged");
    fold(&ws, &with_line(&merged, 3, "l03 folded"));
    saved_and_landable(&fx, &ws, &id, &onto);
}

#[test]
fn a_rebase_a_commit_and_a_fold_then_one_save_leave_one_work_head() {
    let (fx, id, ws, onto, text) = rebasable(false);
    rebase(&ws, &onto, None);
    own(&ws, "f", &with_line(&text, 9, "l09 by own3"), "own3");
    fold(&ws, &with_line(&current(&ws), 9, "l09 folded"));
    saved_and_landable(&fx, &ws, &id, &onto);
}

#[test]
fn a_fold_then_a_rebase_then_one_save_leave_one_work_head() {
    let (fx, id, ws, onto, text) = rebasable(false);
    fold(&ws, &with_line(&text, 3, "l03 folded"));
    rebase(&ws, &onto, None);
    saved_and_landable(&fx, &ws, &id, &onto);
}

#[test]
fn work_on_another_line_of_history_stays_a_second_work_head() {
    let (fx, id, ws, _onto, text) = rebasable(false);
    fold(&ws, &with_line(&text, 3, "l03 folded"));
    json(&ws, &["save"], 0);
    git(&ws, &["checkout", "-q", "--detach", "HEAD~2"]);
    own(&ws, "other", "other\n", "unrelated work");
    json(&ws, &["save"], 0);
    let refused = json(&fx.path, &["land", &id, "--dry-run"], 2);
    assert_eq!(refused["error"]["code"], "several-work-heads", "{refused}");
}
