//! `stw undo` and `stw redo` of a saved stand: the earlier content comes back as a new commit, saved head and worktree
//! together; a vote stays with the head it was given for.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

use super::change::{commit, fixture, git, record, reference, start};
use crate::common::Fx;

/// `stw <args> --json` in `dir` as `agent`; asserts the exit code.
fn run_as(dir: &Path, agent: &str, args: &[&str], env: &[(&str, &str)], exit: i32) -> Value {
    assert!(dir.is_absolute(), "unconfined");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .stdin(Stdio::null())
        .env("STW_AGENT", agent)
        .env_remove("STW_MODEL")
        .envs(env.iter().copied())
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

fn run(dir: &Path, args: &[&str], exit: i32) -> Value {
    run_as(dir, "author-1", args, &[], exit)
}

fn head(ws: &Path) -> String {
    git(ws, &["rev-parse", "HEAD"])
}

fn tree(ws: &Path, rev: &str) -> String {
    git(ws, &["rev-parse", &format!("{rev}^{{tree}}")])
}

fn save(fx: &Fx, id: &str) -> Value {
    run(&fx.path, &["change", "save", id], 0)
}

/// A change with two saved stands: `first` (commit f) and `second` (commit g on top).
fn two_stands() -> (Fx, String, PathBuf, String, String) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "one\n", "feat: f");
    save(&fx, &id);
    let first = head(&ws);
    commit(&ws, "g", "g\n", "feat: g");
    save(&fx, &id);
    let second = head(&ws);
    (fx, id, ws, first, second)
}

/// Saved head, HEAD and files are one new stand with the content of `of`.
fn assert_stand(fx: &Fx, id: &str, ws: &Path, of: &str, never: &[&str]) {
    let now = head(ws);
    assert!(
        !never.contains(&now.as_str()),
        "an old commit came back: {now}"
    );
    assert_eq!(reference(fx, id, "head"), now);
    assert_eq!(tree(ws, &now), tree(ws, of));
    assert_eq!(
        git(ws, &["rev-parse", &format!("{now}^")]),
        git(ws, &["rev-parse", &format!("{of}^")])
    );
    assert_eq!(
        git(ws, &["log", "-1", "--format=%an %ae %ad%n%B", &now]),
        git(ws, &["log", "-1", "--format=%an %ae %ad%n%B", of])
    );
    assert_eq!(git(ws, &["status", "--porcelain"]), "");
}

fn refused(dir: &Path, args: &[&str], code: &str, fx: &Fx, id: &str, ws: &Path) {
    let (at, saved) = (head(ws), reference(fx, id, "head"));
    let no = run(dir, args, if code == "failed" { 1 } else { 2 });
    assert_eq!(no["error"]["code"], code, "{no}");
    assert_eq!((head(ws), reference(fx, id, "head")), (at, saved), "{code}");
}

#[test]
fn a_saved_stand_comes_back_as_a_new_patch_set_and_redo_and_undo_go_on() {
    let (fx, id, ws, first, second) = two_stands();
    let done = run(&ws, &["undo"], 0);
    assert!(
        done["operation"].as_str().unwrap().starts_with("undo-"),
        "{done}"
    );
    assert_stand(&fx, &id, &ws, &first, &[&first, &second]);
    assert!(!ws.join("g").exists());
    let back = head(&ws);
    run(&ws, &["redo"], 0);
    assert_stand(&fx, &id, &ws, &second, &[&first, &second, &back]);
    let again = head(&ws);
    run(&ws, &["undo"], 0);
    assert_stand(&fx, &id, &ws, &first, &[&first, &second, &back, &again]);
    // the history stays: every earlier head is a predecessor, and the review reads the sequence
    let facts = record(&fx, &id);
    assert_eq!(
        facts["facts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["k"] == "edge" && f["kind"] == "undo")
            .count(),
        3,
        "{facts}"
    );
    let preds = git(
        &fx.path,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/stw/changes/{id}/pred/"),
        ],
    );
    for old in [&second, &back, &again] {
        assert!(preds.contains(old.as_str()), "{old}: {preds}");
    }
    run(&fx.path, &["review", "status", &id], 0);
}

#[test]
fn two_undos_go_back_two_saved_stands() {
    let (fx, id, ws, first, second) = two_stands();
    commit(&ws, "h", "h\n", "feat: h");
    save(&fx, &id);
    let third = head(&ws);
    run(&ws, &["undo"], 0);
    assert_stand(&fx, &id, &ws, &second, &[&second, &third]);
    run(&ws, &["undo"], 0);
    assert_stand(&fx, &id, &ws, &first, &[&first, &second, &third]);
    // the commits below a save are not offered on their own, and the first stand has none before it
    refused(&ws, &["undo"], "nothing-to-undo", &fx, &id, &ws);
}

#[test]
fn after_an_undo_land_sees_one_work_head() {
    for committed in [false, true] {
        let (fx, id, ws, _, _) = two_stands();
        if committed {
            // the same for an unsaved `stw change commit`
            fs::write(ws.join("h"), "h\n").unwrap();
            git(&ws, &["add", "-N", "h"]);
            run(&ws, &["change", "commit", "-m", "feat: h"], 0);
        }
        run(&ws, &["undo"], 0);
        git(&ws, &["reset", "-q", "--hard"]);
        commit(&ws, "i", "i\n", "feat: i");
        save(&fx, &id);
        let plan = run(
            &fx.path,
            &["change", "land", &id, "--into", "main", "--dry-run"],
            0,
        );
        assert_eq!(
            plan["data"]["items"][0]["changes"][0]["landing"]["work_heads"],
            json!([head(&ws)]),
            "{committed}: {plan}"
        );
    }
}

fn vote(fx: &Fx, id: &str, head: &str) {
    let reason = fx.path.parent().unwrap().join("reason.txt");
    fs::write(&reason, "checked the range\n").unwrap();
    run_as(
        &fx.path,
        "rev-1",
        &[
            "review",
            "post",
            id,
            "--head",
            head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        &[],
        0,
    );
}

#[test]
fn a_clear_stays_with_its_head_and_an_open_request_refuses_the_undo() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "one\n", "feat: f");
    save(&fx, &id);
    let first = head(&ws);
    run(&fx.path, &["review", "start", &id], 0);
    vote(&fx, &id, &first);
    commit(&ws, "g", "g\n", "feat: g");
    save(&fx, &id);
    let second = head(&ws);
    run(&fx.path, &["review", "start", &id], 0);
    refused(&ws, &["undo"], "review-running", &fx, &id, &ws);
    vote(&fx, &id, &second);
    run(&ws, &["undo"], 0);
    assert_stand(&fx, &id, &ws, &first, &[&first, &second]);
    let target = git(&fx.path, &["rev-parse", "main"]);
    let now = head(&ws);
    let no = run(
        &fx.path,
        &[
            "change",
            "land",
            &id,
            "--into",
            "refs/heads/main",
            "--reviewed",
            "--expect-head",
            &now,
            "--expect-target",
            &target,
            "--dry-run",
        ],
        2,
    );
    assert_eq!(no["outcome"], "refused", "{no}");
    assert!(
        no["error"]["code"].as_str().unwrap().starts_with("review"),
        "{no}"
    );
}

fn check_recovery(done: &Value, pin: &str) {
    assert_eq!(
        done["data"]["items"][0]["autostash"][0]["kept"], pin,
        "{done}"
    );
    let command = done["next"][0]["command"].as_str().unwrap();
    assert!(
        command.starts_with("stw change recover ") && command.ends_with(pin),
        "{done}"
    );
}

#[test]
fn undo_autostash_rerun_at_completion_names_the_kept_pin() {
    for point in ["before-finish", "after-finish"] {
        let (_fx, _, ws, _, _) = two_stands();
        fs::write(ws.join("f"), "saved edit\n").unwrap();
        killed(&ws, &["undo", "--autostash"], point);
        let pin = git(
            &ws,
            &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"],
        );
        let done = run(&ws, &["undo"], 0);
        check_recovery(&done, &pin);
    }
}

#[test]
fn undo_autostash_names_a_staged_addition_that_would_be_overwritten() {
    let (fx, id, ws, _, _) = two_stands();
    git(&ws, &["rm", "f"]);
    git(&ws, &["commit", "-qm", "Remove f"]);
    save(&fx, &id);
    fs::write(ws.join("f"), "replacement\n").unwrap();
    git(&ws, &["add", "f"]);
    let failed = run(&ws, &["undo", "--autostash"], 2);
    let message = failed["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("staged") && message.contains("unstage") && message.contains("move"),
        "{failed}"
    );
    assert_eq!(git(&ws, &["show", ":f"]), "replacement");
    git(&ws, &["restore", "--staged", "--", "f"]);
    fs::rename(ws.join("f"), ws.join("kept")).unwrap();
    run(&ws, &["undo", "--autostash"], 0);
    assert_eq!(
        fs::read_to_string(ws.join("kept")).unwrap(),
        "replacement\n"
    );
    assert_eq!(fs::read_to_string(ws.join("f")).unwrap(), "one\n");
}

#[test]
fn undo_autostash_dry_run_prints_an_executable_next_line() {
    let (_fx, _, ws, first, _) = two_stands();
    fs::write(ws.join("f"), "local\n").unwrap();
    let done = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .env("STW_AGENT", "author-1")
        .args(["undo", "--autostash", "--dry-run"])
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let printed = String::from_utf8(done.stdout).unwrap();
    let command = printed
        .lines()
        .find(|line| line.trim_start().starts_with("stw undo "))
        .unwrap_or_else(|| panic!("{printed}"));
    let result = Command::new("sh")
        .current_dir(&ws)
        .env("STW_AGENT", "author-1")
        .env("STW_BIN", env!("CARGO_BIN_EXE_stw"))
        .args([
            "-c",
            &format!("stw() {{ \"$STW_BIN\" \"$@\"; }}\n{command}"),
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(tree(&ws, "HEAD"), tree(&ws, &first));
    assert_eq!(fs::read_to_string(ws.join("f")).unwrap(), "local\n");
}

#[test]
fn undo_autostash_keeps_the_pin_across_a_kill_before_moving_the_head() {
    let (_fx, id, ws, _, original) = two_stands();
    fs::write(ws.join("f"), "stage\n").unwrap();
    git(&ws, &["add", "f"]);
    fs::write(ws.join("f"), "edit\n").unwrap();
    killed(&ws, &["undo", "--autostash"], "autostash-before-publish");
    let pin = git(
        &ws,
        &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"],
    );
    assert!(
        pin.starts_with(&format!("refs/stw/autostash/{id}/")),
        "{pin}"
    );
    assert_eq!(head(&ws), original);
    assert_eq!(git(&ws, &["show", &format!("{pin}^2:f")]), "stage");
    assert_eq!(git(&ws, &["show", &format!("{pin}:f")]), "edit");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    let done = run(&ws, &["undo"], 0);
    check_recovery(&done, &pin);
    assert_eq!(
        git(
            &ws,
            &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"]
        ),
        pin
    );
}

#[test]
fn undo_autostash_failure_after_parking_exits_one() {
    use crate::absorption::absorb_fx::{wait_bounded, wait_for_file};
    let (fx, id, ws, _, _) = two_stands();
    git(&ws, &["rm", "f"]);
    git(&ws, &["commit", "-qm", "Remove f"]);
    save(&fx, &id);
    let before = head(&ws);
    let before_objects = git(&ws, &["count-objects", "-v"]);
    fs::write(ws.join("g"), "local edits\n").unwrap();
    let release = fx.path.join("release-undo");
    let mut child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .env("STW_ACTOR", "author-1")
        .env("STW_UNDO_PAUSE_AT", "autostash-before-publish")
        .env("STW_UNDO_PAUSE_FILE", &release)
        .args(["undo", "--autostash", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for_file(
        &release.with_extension("reached"),
        &mut child,
        "parked undo",
    );
    assert!(!git(&ws, &["for-each-ref", "refs/stw/autostash/"]).is_empty());
    fs::write(ws.join("f"), "untracked obstruction\n").unwrap();
    fs::write(&release, "").unwrap();
    let output = wait_bounded(child, "parked undo");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "untracked-in-the-way", "{doc}");
    assert_eq!(doc["outcome"], "failed", "{doc}");
    assert_ne!(git(&ws, &["count-objects", "-v"]), before_objects);
    assert_eq!(doc["writes"], json!(["local-ref"]), "{doc}");
    assert!(
        doc["notices"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["code"] == "object-writes-unknown"),
        "{doc}"
    );
    assert_eq!(head(&ws), before);
    assert_eq!(
        fs::read_to_string(ws.join("f")).unwrap(),
        "untracked obstruction\n"
    );
    assert_eq!(fs::read_to_string(ws.join("g")).unwrap(), "local edits\n");
}

#[test]
fn undo_autostash_rolls_back_both_layers_after_a_ref_lock_refusal() {
    let (fx, id, ws, _, _) = two_stands();
    fs::write(ws.join("f"), "stage\n").unwrap();
    git(&ws, &["add", "f"]);
    fs::write(ws.join("f"), "edit\n").unwrap();
    let lock = fx
        .path
        .join(format!(".git/refs/stw/changes/{id}/head.lock"));
    fs::write(&lock, "").unwrap();
    let failed = run(&ws, &["undo", "--autostash"], 1);
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("lock"),
        "{failed}"
    );
    assert_eq!(git(&ws, &["show", ":f"]), "stage");
    assert_eq!(fs::read_to_string(ws.join("f")).unwrap(), "edit\n");
    assert_eq!(git(&ws, &["for-each-ref", "refs/stw/autostash/"]), "");
    let retry = failed["error"]["next"][0]["command"].as_str().unwrap();
    assert_eq!(retry, "stw undo --autostash", "{failed}");
    assert!(failed["error"]["message"].as_str().unwrap().contains(retry));
    fs::remove_file(lock).unwrap();
    let args = retry.split_whitespace().skip(1).collect::<Vec<_>>();
    run(&ws, &args, 0);
    assert_eq!(git(&ws, &["show", ":f"]), "stage");
    assert_eq!(fs::read_to_string(ws.join("f")).unwrap(), "edit\n");
}

#[test]
fn undo_autostash_carries_both_layers_and_honours_the_override() {
    let (fx, id, ws, first, second) = two_stands();
    fs::write(ws.join("f"), "index\n").unwrap();
    git(&ws, &["add", "f"]);
    fs::write(ws.join("f"), "local\n").unwrap();
    fs::write(ws.join("loose"), "mine\n").unwrap();
    git(&ws, &["config", "rebase.autoStash", "true"]);
    refused(
        &ws,
        &["undo", "--no-autostash"],
        "dirty-worktree",
        &fx,
        &id,
        &ws,
    );
    let planned = run(&ws, &["undo", "--autostash", "--dry-run"], 0);
    assert_eq!(planned["outcome"], "planned");
    assert!(planned["next"][0]["command"]
        .as_str()
        .unwrap()
        .ends_with(" --autostash"));
    assert_eq!(head(&ws), second);
    assert_eq!(git(&ws, &["for-each-ref", "refs/stw/autostash"]), "");
    let done = run(&ws, &["undo"], 0);
    assert_eq!(
        done["data"]["items"][0]["autostash"],
        json!([{"id":id, "restored":true, "kept":null}]),
        "{done}"
    );
    assert_eq!(tree(&ws, "HEAD"), tree(&ws, &first));
    assert_eq!(git(&ws, &["show", ":f"]), "index");
    assert_eq!(fs::read_to_string(ws.join("f")).unwrap(), "local\n");
    assert_eq!(fs::read_to_string(ws.join("loose")).unwrap(), "mine\n");
    assert_eq!(git(&ws, &["for-each-ref", "refs/stw/autostash"]), "");
}

#[test]
fn undo_autostash_text_prints_a_recovery_line_that_runs_as_is() {
    let (_fx, _, ws, _, _) = two_stands();
    fs::write(ws.join("g"), "staged\n").unwrap();
    git(&ws, &["add", "g"]);
    fs::write(ws.join("g"), "local\n").unwrap();
    let done = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .env("STW_AGENT", "author-1")
        .args(["undo", "--autostash"])
        .output()
        .unwrap();
    assert!(done.status.success(), "{done:?}");
    let printed = String::from_utf8(done.stdout).unwrap();
    let command = printed
        .lines()
        .find(|line| line.trim_start().starts_with("stw change recover "))
        .unwrap_or_else(|| panic!("{printed}"));
    let path = super::change::recover_from_line(&ws, command);
    assert_eq!(git(&path, &["show", ":g"]), "staged");
    assert_eq!(fs::read_to_string(path.join("g")).unwrap(), "local\n");
}

#[test]
fn undo_autostash_conflict_recovers_the_original_index_and_file_from_the_printed_command() {
    let (_fx, _, ws, _, _) = two_stands();
    fs::write(ws.join("g"), "staged\n").unwrap();
    git(&ws, &["add", "g"]);
    fs::write(ws.join("g"), "local\n").unwrap();
    let old = head(&ws);
    let done = run(&ws, &["undo", "--autostash"], 0);
    assert_eq!(
        done["data"]["items"][0]["autostash"][0]["restored"], false,
        "{done}"
    );
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    let command = done["next"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["command"].as_str())
        .find(|cmd| cmd.starts_with("stw change recover "))
        .unwrap();
    let cwd = ws.join("recover here");
    fs::create_dir(&cwd).unwrap();
    let recovered = super::change::recover_from_line(&cwd, command);
    assert_eq!(head(&recovered), old);
    assert_eq!(git(&recovered, &["show", ":g"]), "staged");
    assert_eq!(fs::read_to_string(recovered.join("g")).unwrap(), "local\n");
}

#[test]
fn local_work_another_agent_and_a_closed_change_refuse_the_undo() {
    let (fx, id, ws, _, second) = two_stands();
    run(&fx.path, &["claim", &id], 0);
    let other = run_as(&ws, "author-2", &["undo"], &[], 2);
    assert_eq!(other["error"]["code"], "claimed-by-other", "{other}");

    fs::write(ws.join("f"), "changed\n").unwrap();
    refused(&ws, &["undo"], "dirty-worktree", &fx, &id, &ws);
    git(&ws, &["checkout", "-q", "--", "f"]);

    // a commit on top that no record knows
    fs::write(ws.join("h"), "h\n").unwrap();
    git(&ws, &["add", "h"]);
    git(&ws, &["commit", "-qm", "feat: h"]);
    refused(&ws, &["undo"], "moved-since", &fx, &id, &ws);
    git(&ws, &["reset", "-q", "--hard", &second]);

    // another worktree
    let op = run(&ws, &["undo", "--dry-run"], 0);
    assert_eq!(op["outcome"], "planned", "{op}");
    let named = git(
        &fx.path,
        &["for-each-ref", "--format=%(refname)", "refs/stw/op/"],
    );
    let save_op = named
        .lines()
        .filter_map(|l| l.split('/').nth(3))
        .filter(|i| i.starts_with("save-"))
        .max()
        .unwrap()
        .to_string();
    refused(
        &fx.path,
        &["undo", &save_op],
        "foreign-operation",
        &fx,
        &id,
        &ws,
    );
    refused(
        &fx.path,
        &["undo", &save_op, "--force"],
        "foreign-operation",
        &fx,
        &id,
        &ws,
    );

    run(&fx.path, &["change", "abandon", &id], 0);
    let gone = run(&fx.path, &["undo", &save_op, "--force"], 2);
    assert_ne!(gone["outcome"], "done", "{gone}");
}

#[test]
fn an_untracked_file_in_the_way_refuses_the_redo() {
    let (fx, id, ws, _, _) = two_stands();
    run(&ws, &["undo"], 0);
    fs::write(ws.join("g"), "mine\n").unwrap();
    refused(&ws, &["redo"], "file-in-the-way", &fx, &id, &ws);
}

#[test]
fn a_published_change_keeps_its_saved_stands() {
    let (fx, id, ws, _, second) = two_stands();
    let remote = fx.path.parent().unwrap().join("remote.git");
    git(
        &fx.path,
        &["init", "-q", "--bare", remote.to_str().unwrap()],
    );
    git(
        &fx.path,
        &["remote", "set-url", "origin", remote.to_str().unwrap()],
    );
    run(&fx.path, &["review", "start", &id], 0);
    vote(&fx, &id, &second);
    run(
        &fx.path,
        &["change", "publish", &id, "--branch", "topic"],
        0,
    );
    refused(&ws, &["undo"], "published", &fx, &id, &ws);
}

#[test]
fn an_interrupted_undo_survives_a_save_and_is_finished() {
    let (fx, id, ws, first, second) = two_stands();
    let killed = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .env("STW_AGENT", "author-1")
        .env("STW_UNDO_KILL_AT", "stand-between")
        .stdin(Stdio::null())
        .arg("undo")
        .output()
        .unwrap();
    assert!(!killed.status.success(), "{killed:?}");
    let chosen = reference(&fx, &id, "head");
    assert_ne!(chosen, second);
    assert_eq!(head(&ws), second);
    // the save of another command does not write the old stand back
    let no = run(&fx.path, &["change", "save", &id], 2);
    assert_eq!(no["error"]["code"], "head-seen-before", "{no}");
    assert_eq!(reference(&fx, &id, "head"), chosen);
    run(&ws, &["undo"], 0);
    assert_eq!(head(&ws), chosen);
    assert_stand(&fx, &id, &ws, &first, &[&first, &second]);
}

#[test]
fn the_restack_of_prepare_is_taken_back_with_its_base() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "one\n", "feat: f");
    save(&fx, &id);
    let first = head(&ws);
    run(&fx.path, &["review", "start", &id], 0);
    vote(&fx, &id, &first);
    let base =
        |fx: &Fx| run(&fx.path, &["change", "show", &id], 0)["data"]["change"]["base"].clone();
    let old_base = base(&fx);
    git(
        &fx.path,
        &["commit", "-q", "--allow-empty", "-m", "main moves"],
    );
    let target = git(&fx.path, &["rev-parse", "main"]);
    run(
        &fx.path,
        &[
            "change",
            "prepare",
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            &first,
            "--expect-target",
            &target,
        ],
        0,
    );
    let prepared = head(&ws);
    assert_eq!(base(&fx), json!(target));
    run(&ws, &["undo"], 0);
    assert_stand(&fx, &id, &ws, &first, &[&first, &prepared]);
    assert_eq!(base(&fx), old_base);
}

#[test]
fn an_older_save_and_a_resume_after_new_work_are_refused() {
    let (fx, id, ws, _, _) = two_stands();
    let older = run(&ws, &["undo", "--dry-run"], 0)["data"]["items"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    commit(&ws, "h", "h\n", "feat: h");
    save(&fx, &id);
    refused(&ws, &["undo", &older], "moved-since", &fx, &id, &ws);

    let killed = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .env("STW_AGENT", "author-1")
        .env("STW_UNDO_KILL_AT", "stand-between")
        .stdin(Stdio::null())
        .arg("undo")
        .output()
        .unwrap();
    assert!(!killed.status.success(), "{killed:?}");
    // work on top of the old head: the interrupted run must not move the worktree away from it
    fs::write(ws.join("i"), "i\n").unwrap();
    git(&ws, &["add", "i"]);
    git(&ws, &["commit", "-qm", "feat: i"]);
    refused(&ws, &["undo"], "moved-since", &fx, &id, &ws);
}

/// `stw <args>` as `author-1`, killed at the write point `at`.
fn killed(ws: &Path, args: &[&str], at: &str) {
    assert!(ws.is_absolute(), "unconfined");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(ws)
        .env("STW_AGENT", "author-1")
        .env("STW_UNDO_KILL_AT", at)
        .stdin(Stdio::null())
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.code().is_none(), "{at}: not killed: {out:?}");
}

/// Every place where `undo` and `redo` write, in order; from `stand-after-refs` on the saved head has moved.
const WRITE_POINTS: [&str; 12] = [
    "start",
    "between-prepare",
    "after-prepare",
    "stand-before-refs",
    "stand-after-refs",
    "stand-between",
    "stand-after-reset",
    "before-refs",
    "after-refs",
    "before-finish",
    "after-finish",
    "after-undone-by",
];

#[test]
fn a_kill_at_every_write_point_is_finished_or_aborted_and_save_works() {
    let moved_from = WRITE_POINTS
        .iter()
        .position(|p| *p == "stand-after-refs")
        .unwrap();
    for cmd in ["undo", "redo"] {
        for (i, at) in WRITE_POINTS.iter().enumerate() {
            for abort in [false, true] {
                let case = format!("{cmd} killed at {at}, abort {abort}");
                let (fx, id, ws, first, second) = two_stands();
                run(&fx.path, &["claim", &id], 0);
                let (mut old, mut wanted) = (second.clone(), first.clone());
                if cmd == "redo" {
                    run(&ws, &["undo"], 0);
                    (old, wanted) = (head(&ws), second.clone());
                }
                killed(&ws, &[cmd], at);
                // a run that wrote its record is closed by the owner only
                if i > 1 && *at != "after-undone-by" {
                    let other = run_as(&ws, "author-2", &[cmd, "--abort"], &[], 2);
                    assert_eq!(
                        other["error"]["code"], "claimed-by-other",
                        "{case}: {other}"
                    );
                }
                let content = if abort {
                    let recorded = i > 1 && *at != "after-undone-by";
                    let out = run(&ws, &[cmd, "--abort"], if recorded { 0 } else { 2 });
                    if !recorded {
                        assert_eq!(out["error"]["code"], "nothing-to-abort", "{case}: {out}");
                    }
                    if i >= moved_from {
                        &wanted
                    } else {
                        &old
                    }
                } else {
                    if *at != "after-undone-by" {
                        run(&ws, &[cmd], 0);
                    }
                    &wanted
                };
                let now = head(&ws);
                assert_eq!(reference(&fx, &id, "head"), now, "{case}");
                assert_eq!(tree(&ws, &now), tree(&ws, content), "{case}");
                assert_eq!(git(&ws, &["status", "--porcelain"]), "", "{case}");
                let saved = run(&fx.path, &["change", "save", &id], 0);
                assert_eq!(head(&ws), now, "{case}: {saved}");
                commit(&ws, "z", "z\n", "feat: z");
                save(&fx, &id);
                assert_eq!(reference(&fx, &id, "head"), head(&ws), "{case}");
            }
        }
    }
}

#[test]
fn an_interrupted_redo_overwrites_no_ignored_file() {
    for at in ["after-prepare", "stand-between"] {
        let (fx, id, ws, _, second) = two_stands();
        run(&ws, &["undo"], 0);
        killed(&ws, &["redo"], at);
        let exclude = fx.path.join(".git/info/exclude");
        fs::write(&exclude, "g\n").unwrap();
        fs::write(ws.join("g"), "mine\n").unwrap();
        for args in [&["redo"][..], &["redo", "--abort"]] {
            // nothing moved yet after `after-prepare`: that run is closed, not finished
            if at == "after-prepare" && args.len() > 1 {
                continue;
            }
            let no = run(&ws, args, 2);
            assert_eq!(no["error"]["code"], "file-in-the-way", "{at}: {no}");
            assert_eq!(fs::read_to_string(ws.join("g")).unwrap(), "mine\n", "{at}");
        }
        fs::remove_file(ws.join("g")).unwrap();
        run(&ws, &["redo"], 0);
        assert_eq!(tree(&ws, "HEAD"), tree(&ws, &second), "{at}");
        assert_eq!(reference(&fx, &id, "head"), head(&ws), "{at}");
    }
}

#[test]
fn a_review_requested_after_the_kill_stops_a_run_that_moved_nothing() {
    let (fx, id, ws, _, _) = two_stands();
    killed(&ws, &["undo"], "after-prepare");
    run(&fx.path, &["review", "start", &id], 0);
    refused(&ws, &["undo"], "review-running", &fx, &id, &ws);
}

#[test]
fn the_report_and_the_oplog_name_the_new_commit() {
    let (fx, id, ws, _, second) = two_stands();
    let mut before = second;
    for cmd in ["undo", "redo"] {
        let done = run(&ws, &[cmd], 0);
        let now = head(&ws);
        assert_eq!(
            done["data"]["items"][0]["refs"][0]["from"],
            before.as_str(),
            "{cmd}: {done}"
        );
        assert_eq!(
            done["data"]["items"][0]["refs"][0]["to"],
            now.as_str(),
            "{cmd}: {done}"
        );
        let log = fs::read_to_string(fx.path.join(".git/stw/oplog/refs.log")).unwrap();
        assert!(
            log.contains(&format!("\t{before}\t{now}\trefs/stw/changes/{id}/head\t")),
            "{cmd}: {log}"
        );
        before = now;
    }
}

/// A new time stamp with the same content.
fn touch(file: &Path) {
    assert!(file.is_absolute(), "unconfined");
    let done = Command::new("touch")
        .args(["-t", "200101010000"])
        .arg(file)
        .status()
        .unwrap();
    assert!(done.success(), "{file:?}");
}

#[test]
fn a_touched_file_stops_no_undo_redo_or_rerun() {
    let (fx, id, ws, first, second) = two_stands();
    for (cmd, of) in [("undo", &first), ("redo", &second)] {
        // `f` stays, `g` is removed by the undo; `g` is back before the redo
        for file in ["f", "g"] {
            if ws.join(file).exists() {
                touch(&ws.join(file));
            }
        }
        run(&ws, &[cmd], 0);
        assert_eq!(tree(&ws, "HEAD"), tree(&ws, of), "{cmd}");
        assert_eq!(reference(&fx, &id, "head"), head(&ws), "{cmd}");
        assert_eq!(git(&ws, &["status", "--porcelain"]), "", "{cmd}");
        save(&fx, &id);
    }
    for args in [&["undo"][..], &["undo", "--abort"]] {
        let (fx, id, ws, first, _) = two_stands();
        killed(&ws, &["undo"], "stand-between");
        touch(&ws.join("g"));
        run(&ws, args, 0);
        assert_eq!(tree(&ws, "HEAD"), tree(&ws, &first), "{args:?}");
        assert_eq!(reference(&fx, &id, "head"), head(&ws), "{args:?}");
        save(&fx, &id);
    }
}

#[test]
fn a_held_index_stops_the_undo_before_anything_moves() {
    let (fx, id, ws, _, _) = two_stands();
    let index = git(
        &ws,
        &["rev-parse", "--path-format=absolute", "--git-path", "index"],
    );
    let lock = PathBuf::from(format!("{index}.lock"));
    fs::write(&lock, "").unwrap();
    refused(&ws, &["undo"], "failed", &fx, &id, &ws);
    fs::remove_file(&lock).unwrap();
    run(&ws, &["undo"], 0);
}

#[test]
fn a_left_over_ref_lock_is_named() {
    let (fx, id, ws, first, _) = two_stands();
    let lock = fx
        .path
        .join(format!(".git/refs/stw/changes/{id}/head.lock"));
    fs::write(&lock, "").unwrap();
    for _ in 0..2 {
        let no = run(&ws, &["undo"], 1);
        assert!(
            no["error"]["message"]
                .as_str()
                .unwrap()
                .contains("head.lock"),
            "{no}"
        );
    }
    fs::remove_file(&lock).unwrap();
    run(&ws, &["undo"], 0);
    assert_eq!(tree(&ws, "HEAD"), tree(&ws, &first));
}

#[test]
fn a_review_requested_after_the_saved_head_moved_does_not_stop_the_rerun() {
    let (fx, id, ws, first, _) = two_stands();
    killed(&ws, &["undo"], "stand-after-reset");
    run(&fx.path, &["review", "start", &id], 0);
    run(&ws, &["undo"], 0);
    assert_eq!(tree(&ws, "HEAD"), tree(&ws, &first));
}

#[test]
fn a_rerun_with_a_changed_tracked_file_is_dirty_and_stash_leads_out() {
    for args in [&["redo"][..], &["redo", "--abort"]] {
        let fx = fixture();
        let (id, ws) = start(&fx.path);
        commit(&ws, "f", "one\n", "feat: f");
        save(&fx, &id);
        fs::write(ws.join("g"), "g\n").unwrap();
        fs::write(ws.join("h"), "h\n").unwrap();
        commit(&ws, "f", "two\n", "feat: g and h");
        save(&fx, &id);
        let second = head(&ws);
        run(&ws, &["undo"], 0);
        killed(&ws, &["redo"], "stand-between");
        // as a stopped `git reset` leaves it: one file moved, and own files where others come
        fs::write(ws.join("f"), "two\n").unwrap();
        fs::write(fx.path.join(".git/info/exclude"), "h\n").unwrap();
        fs::write(ws.join("g"), "untracked\n").unwrap();
        fs::write(ws.join("h"), "ignored\n").unwrap();
        let no = run(&ws, args, 2);
        assert_eq!(no["error"]["code"], "dirty-worktree", "{no}");
        let message = no["error"]["message"].as_str().unwrap();
        assert!(message.contains("`git stash push -m <label>`"), "{message}");
        assert!(
            message.contains("`git stash list --format='%H %gs'`"),
            "{message}"
        );
        assert!(
            message.contains("`git stash apply <stash-id>`"),
            "{message}"
        );
        assert!(!message.contains("`git stash pop`"), "{message}");
        assert!(
            !message.contains("reset") && !message.contains("commit"),
            "{message}"
        );
        git(&ws, &["stash", "-q"]);
        let no = run(&ws, args, 2);
        assert_eq!(no["error"]["code"], "file-in-the-way", "{no}");
        let message = no["error"]["message"].as_str().unwrap();
        assert!(message.contains("g, h"), "{message}");
        for (file, own) in [("g", "untracked\n"), ("h", "ignored\n")] {
            assert_eq!(fs::read_to_string(ws.join(file)).unwrap(), own, "{args:?}");
            fs::rename(ws.join(file), fx.path.parent().unwrap().join(file)).unwrap();
        }
        run(&ws, args, 0);
        assert_eq!(tree(&ws, "HEAD"), tree(&ws, &second), "{args:?}");
        assert_eq!(reference(&fx, &id, "head"), head(&ws), "{args:?}");
        assert!(
            git(&ws, &["stash", "list"]).contains("stash@{0}"),
            "{args:?}"
        );
        save(&fx, &id);
    }
}

#[test]
fn a_moved_submodule_and_a_touched_file_stop_no_undo() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    // a gitlink to a repository inside the worktree
    let sub = ws.join("sub");
    fs::create_dir(&sub).unwrap();
    git(&sub, &["init", "-q"]);
    commit(&sub, "s", "one\n", "feat: s");
    commit(&ws, "f", "one\n", "feat: f");
    save(&fx, &id);
    assert!(git(&ws, &["ls-tree", "HEAD", "sub"]).starts_with("160000"));
    let first = head(&ws);
    commit(&ws, "g", "g\n", "feat: g");
    save(&fx, &id);
    commit(&sub, "s", "two\n", "feat: s again");
    let moved = head(&sub);
    touch(&ws.join("g"));
    run(&ws, &["undo"], 0);
    assert_eq!(tree(&ws, "HEAD"), tree(&ws, &first));
    assert_eq!(reference(&fx, &id, "head"), head(&ws));
    assert_eq!(head(&sub), moved);
    assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "");
}

// macOS refuses such a file name
#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_is_not_utf8_stops_no_undo() {
    use std::os::unix::ffi::OsStrExt;
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let odd = ws.join(std::ffi::OsStr::from_bytes(b"n\xff"));
    fs::write(&odd, "one\n").unwrap();
    commit(&ws, "f", "one\n", "feat: f");
    save(&fx, &id);
    let first = head(&ws);
    fs::write(&odd, "two\n").unwrap();
    commit(&ws, "g", "g\n", "feat: g");
    save(&fx, &id);
    touch(&odd);
    run(&ws, &["undo"], 0);
    assert_eq!(tree(&ws, "HEAD"), tree(&ws, &first));
    assert_eq!(reference(&fx, &id, "head"), head(&ws));
    assert_eq!(fs::read(&odd).unwrap(), b"one\n");
}

/// A `git` first on `PATH` that fails every `update-index` and passes all else on.
fn failing_refresh() -> (tempfile::TempDir, std::ffi::OsString) {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let shim = tempfile::tempdir().unwrap();
    let file = shim.path().join("git");
    fs::write(
        &file,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = update-index ] && {{ echo 'g: needs update'; exit 1; }}; done\nexec \"{}\" \"$@\"\n",
            real.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    let dirs = std::iter::once(shim.path().to_owned()).chain(std::env::split_paths(&path));
    let joined = std::env::join_paths(dirs).unwrap();
    (shim, joined)
}

#[test]
fn a_failing_refresh_stops_the_undo_before_anything_moves() {
    let (fx, id, ws, first, _) = two_stands();
    let (_shim, path) = failing_refresh();
    let (at, saved) = (head(&ws), reference(&fx, &id, "head"));
    let no = run_as(
        &ws,
        "author-1",
        &["undo"],
        &[("PATH", path.to_str().unwrap())],
        1,
    );
    assert!(
        no["error"]["message"]
            .as_str()
            .unwrap()
            .contains("needs update"),
        "{no}"
    );
    assert_eq!(
        (head(&ws), reference(&fx, &id, "head")),
        (at, saved),
        "{no}"
    );
    run(&ws, &["undo"], 0);
    assert_eq!(tree(&ws, "HEAD"), tree(&ws, &first));
}
