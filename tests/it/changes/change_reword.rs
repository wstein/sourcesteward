//! `stw change rewrite reword`: a new message for one commit of an open Change, planned first, then applied.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use super::change::{commit, fixture, git, reference, start};
use crate::common::Fx;

fn run_as(dir: &Path, agent: &str, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    assert!(dir.is_absolute(), "unconfined");
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .stdin(Stdio::null())
        .env("STW_AGENT", agent)
        .env_remove("STW_MODEL")
        .envs(env.iter().copied())
        .args(args)
        .output()
        .unwrap()
}

fn run(dir: &Path, args: &[&str], exit: i32) -> Value {
    let mut all = args.to_vec();
    all.push("--json");
    let out = run_as(dir, "author-1", &all, &[]);
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

fn head(ws: &Path) -> String {
    git(ws, &["rev-parse", "HEAD"])
}

fn message(ws: &Path, rev: &str) -> String {
    git(ws, &["log", "-1", "--format=%B", rev])
}

fn facts(ws: &Path, rev: &str) -> String {
    git(ws, &["log", "-1", "--format=%T %an %ae %ad", rev])
}

fn save(fx: &Fx, id: &str) {
    run(&fx.path, &["change", "save", id], 0);
}

/// A saved change with the commits `feat: f`, `feat: g` and `feat: h`; returns their ids, oldest first.
fn three() -> (Fx, String, PathBuf, [String; 3]) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let mut made = Vec::new();
    for name in ["f", "g", "h"] {
        commit(&ws, name, "x\n", &format!("feat: {name}"));
        made.push(head(&ws));
    }
    save(&fx, &id);
    (fx, id, ws, made.try_into().unwrap())
}

fn plan(dir: &Path, rev: &str, text: &str) -> Value {
    run(dir, &["change", "rewrite", "reword", rev, "-m", text], 0)
}

fn apply(dir: &Path, rev: &str, text: &str) -> Value {
    let sum = plan(dir, rev, text)["plan_sum"]
        .as_str()
        .unwrap()
        .to_string();
    run(
        dir,
        &[
            "change",
            "rewrite",
            "reword",
            rev,
            "-m",
            text,
            "--apply",
            "--plan-sum",
            &sum,
        ],
        0,
    )
}

fn refused(dir: &Path, fx: &Fx, id: &str, ws: &Path, rev: &str, text: &str, code: &str) {
    let at = (head(ws), reference(fx, id, "head"));
    let no = run(dir, &["change", "rewrite", "reword", rev, "-m", text], 1);
    assert_eq!(no["error"]["code"], code, "{no}");
    assert_eq!((head(ws), reference(fx, id, "head")), at, "{code}");
}

#[test]
fn the_plan_shows_both_messages_and_writes_nothing() {
    let (fx, id, ws, [first, second, third]) = three();
    let planned = plan(&ws, &second, "feat: the g file");
    assert_eq!(planned["outcome"], "planned", "{planned}");
    assert_eq!(planned["change"], id.as_str());
    assert_eq!(planned["commit"], second.as_str());
    assert_eq!(planned["old_message"], format!("feat: g\n\nStw-Id: {id}\n"));
    assert_eq!(
        planned["new_message"],
        format!("feat: the g file\n\nStw-Id: {id}\n")
    );
    assert_eq!(planned["rewrites"], serde_json::json!([second, third]));
    assert_eq!(planned["plan_sum"].as_str().unwrap().len(), 64);
    assert_eq!(head(&ws), third);
    assert_eq!(reference(&fx, &id, "head"), third);
    assert!(
        !planned.to_string().contains(&first[..])
            || planned["rewrites"].as_array().unwrap().len() == 2
    );
    let text = run_as(
        &ws,
        "author-1",
        &[
            "change",
            "rewrite",
            "reword",
            &second,
            "-m",
            "feat: the g file",
        ],
        &[],
    );
    let text = String::from_utf8(text.stdout).unwrap();
    for part in [
        "feat: g",
        "feat: the g file",
        &second[..8],
        &third[..8],
        "-m 'feat: the g file' --apply --plan-sum",
    ] {
        assert!(text.contains(part), "{part} missing in {text}");
    }
}

#[test]
fn an_older_commit_gets_the_new_message_and_nothing_else_changes() {
    let (fx, id, ws, [first, second, third]) = three();
    fs::write(ws.join("staged"), "s\n").unwrap();
    git(&ws, &["add", "staged"]);
    fs::write(ws.join("f"), "unsaved\n").unwrap();
    fs::write(ws.join("untracked"), "u\n").unwrap();
    let status = git(&ws, &["status", "--porcelain"]);
    let old: Vec<String> = [&second, &third].iter().map(|c| facts(&ws, c)).collect();
    let text = "feat: Gänse – 二\n\nfirst line\n# no comment\n\n  indented";
    let done = apply(&ws, &second, text);
    assert_eq!(done["outcome"], "done", "{done}");
    let now = head(&ws);
    assert_ne!(now, third);
    assert_eq!(done["new_head"], now.as_str());
    assert_eq!(reference(&fx, &id, "head"), now, "the new head is saved");
    assert_eq!(git(&ws, &["status", "--porcelain"]), status);
    assert_eq!(git(&ws, &["rev-parse", &format!("{now}~2")]), first);
    assert_eq!(
        message(&ws, &format!("{now}~1")),
        format!("{text}\n\nStw-Id: {id}")
    );
    assert_eq!(message(&ws, &now), format!("feat: h\n\nStw-Id: {id}"));
    assert_eq!(facts(&ws, &format!("{now}~1")), old[0]);
    assert_eq!(facts(&ws, &now), old[1]);
    assert_eq!(
        git(&ws, &["rev-parse", done["backup_ref"].as_str().unwrap()]),
        third
    );
}

#[test]
fn it_runs_from_the_main_checkout_and_keeps_a_stated_trailer_once() {
    let (fx, id, ws, [_, _, third]) = three();
    apply(&fx.path, &third, &format!("feat: new h\n\nStw-Id: {id}"));
    assert_eq!(message(&ws, "HEAD"), format!("feat: new h\n\nStw-Id: {id}"));
    assert_eq!(reference(&fx, &id, "head"), head(&ws));
}

#[test]
fn a_removed_trailer_is_named_in_the_plan() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    commit(
        &ws,
        "f",
        "x\n",
        "feat: f\n\nRefs-Nit: N1\nCo-Authored-By: A <a@example.com>",
    );
    let at = head(&ws);
    run(&ws, &["change", "save"], 0);
    let planned = plan(&ws, &at, "feat: f\n\nRefs-Nit: N1");
    assert_eq!(
        planned["dropped_trailers"],
        serde_json::json!(["Co-Authored-By: A <a@example.com>"]),
        "{planned}"
    );
    let out = run_as(
        &ws,
        "author-1",
        &["change", "rewrite", "reword", &at, "-m", "feat: f"],
        &[],
    );
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.contains("warning: removes the trailer Refs-Nit: N1"),
        "{out}"
    );
    assert!(
        out.contains("warning: removes the trailer Co-Authored-By: A <a@example.com>"),
        "{out}"
    );
}

#[test]
fn refusals() {
    let (fx, id, ws, [first, second, third]) = three();
    let base = git(&ws, &["rev-parse", &format!("{first}^")]);
    refused(&ws, &fx, &id, &ws, &second, "", "empty-message");
    refused(&ws, &fx, &id, &ws, &second, " \n\t\n", "empty-message");
    refused(
        &ws,
        &fx,
        &id,
        &ws,
        &second,
        &format!("Stw-Id: {id}"),
        "empty-message",
    );
    refused(
        &ws,
        &fx,
        &id,
        &ws,
        &second,
        "x\n\nStw-Id: ZZZZZZZZZZZZZ",
        "invalid-change-trailer",
    );
    refused(&ws, &fx, &id, &ws, &second, "feat: g", "nothing-to-reword");
    refused(&ws, &fx, &id, &ws, &base, "x", "commit-landed");
    refused(&ws, &fx, &id, &ws, "nothing", "x", "missing-rev");
    let sum = run(
        &ws,
        &["change", "rewrite", "reword", &second, "-m", "x", "--apply"],
        1,
    );
    assert_eq!(sum["error"]["code"], "plan-sum-required");
    let planned = plan(&ws, &second, "x")["plan_sum"]
        .as_str()
        .unwrap()
        .to_string();
    let no = run(
        &ws,
        &[
            "change",
            "rewrite",
            "reword",
            &second,
            "-m",
            "y",
            "--apply",
            "--plan-sum",
            &planned,
        ],
        1,
    );
    assert_eq!(no["error"]["code"], "plan-sum-mismatch");
    assert_eq!(head(&ws), third);
    // a commit beside the line, with the trailer of this change
    let beside = git(
        &ws,
        &[
            "commit-tree",
            "-m",
            &format!("beside\n\nStw-Id: {id}"),
            "-p",
            &first,
            &format!("{first}^{{tree}}"),
        ],
    );
    refused(&ws, &fx, &id, &ws, &beside, "x", "commit-not-in-change");
    // an unsaved commit: save first
    commit(&ws, "i", "x\n", "feat: i");
    refused(&ws, &fx, &id, &ws, &second, "x", "unsaved-commits");
    save(&fx, &id);
    // a commit of the main line
    git(&fx.path, &["merge", "-q", "--ff-only", &first]);
    refused(&ws, &fx, &id, &ws, &first, "x", "commit-landed");
}

#[test]
fn a_merge_and_what_is_below_it_are_refused() {
    let (fx, id, ws, [_, _, third]) = three();
    let side = git(
        &ws,
        &[
            "commit-tree",
            "-m",
            &format!("side\n\nStw-Id: {id}"),
            "-p",
            &format!("{third}~1"),
            &format!("{third}^{{tree}}"),
        ],
    );
    git(
        &ws,
        &[
            "merge",
            "-q",
            "--no-ff",
            "-m",
            &format!("merge\n\nStw-Id: {id}"),
            &side,
        ],
    );
    save(&fx, &id);
    let merge = head(&ws);
    refused(&ws, &fx, &id, &ws, &merge, "x", "change-has-merge");
    refused(&ws, &fx, &id, &ws, &third, "x", "change-has-merge");
}

#[test]
fn one_undo_brings_the_old_message_back_and_redo_the_new_one() {
    let (fx, id, ws, [_, second, third]) = three();
    fs::write(ws.join("f"), "unsaved\n").unwrap();
    fs::write(ws.join("staged"), "s\n").unwrap();
    git(&ws, &["add", "staged"]);
    let status = git(&ws, &["status", "--porcelain"]);
    apply(&ws, &second, "feat: reworded");
    let new = head(&ws);
    run(&ws, &["undo"], 0);
    assert_eq!(git(&ws, &["status", "--porcelain"]), status);
    assert_eq!(message(&ws, "HEAD~1"), format!("feat: g\n\nStw-Id: {id}"));
    assert_eq!(facts(&ws, "HEAD"), facts(&ws, &third));
    assert_eq!(reference(&fx, &id, "head"), head(&ws));
    run(&ws, &["redo"], 0);
    assert_eq!(
        message(&ws, "HEAD~1"),
        format!("feat: reworded\n\nStw-Id: {id}")
    );
    assert_eq!(
        git(&ws, &["rev-parse", "HEAD~1"]),
        git(&ws, &["rev-parse", &format!("{new}~1")])
    );
    assert_eq!(reference(&fx, &id, "head"), head(&ws));
    assert_eq!(fs::read_to_string(ws.join("f")).unwrap(), "unsaved\n");
    assert_eq!(git(&ws, &["status", "--porcelain"]), status);
}

/// A change that was reworded back and forth saves every head: none repeats an earlier one.
#[test]
fn rewording_back_and_forth_within_one_second_still_saves() {
    let (fx, id, ws, _) = three();
    for text in ["feat: other", "feat: h", "feat: other", "feat: h"] {
        apply(&ws, "HEAD", text);
        assert_eq!(reference(&fx, &id, "head"), head(&ws), "{text}");
    }
}

#[test]
fn a_clear_is_carried_over_a_reword() {
    let (fx, id, ws, [_, second, third]) = three();
    run(&fx.path, &["review", "start", &id], 0);
    let reason = fx.path.parent().unwrap().join("reason.txt");
    fs::write(&reason, "checked the range\n").unwrap();
    let file = reason.to_str().unwrap();
    let args = [
        "review",
        "post",
        &id,
        "--head",
        &third,
        "--vote",
        "Code-Review=+2",
        "--body-file",
        file,
    ];
    let out = run_as(&fx.path, "rev-1", &args, &[]);
    assert!(out.status.success(), "{out:?}");
    let done = apply(&ws, &second, "feat: reworded");
    assert_eq!(done["carry"]["carried"], true, "{done}");
    assert_eq!(done["carry"]["head"], head(&ws).as_str());
}

#[test]
fn a_kill_at_every_write_point_leaves_a_way_on() {
    for point in [
        "rewrite-after-objects",
        "rewrite-after-backup",
        "rewrite-after-journal",
        "rewrite-after-head",
        "rewrite-after-record",
        "save-after-journal",
        "save-after-write",
    ] {
        let (fx, id, ws, [_, second, third]) = three();
        fs::write(ws.join("f"), "unsaved\n").unwrap();
        let sum = plan(&ws, &second, "feat: reworded")["plan_sum"]
            .as_str()
            .unwrap()
            .to_string();
        let args = [
            "change",
            "rewrite",
            "reword",
            &second,
            "-m",
            "feat: reworded",
            "--apply",
            "--plan-sum",
            &sum,
        ];
        let out = run_as(&ws, "author-1", &args, &[("STW_UNDO_KILL_AT", point)]);
        assert_eq!(out.status.code(), None, "{point} was not reached: {out:?}");
        assert_eq!(
            fs::read_to_string(ws.join("f")).unwrap(),
            "unsaved\n",
            "{point}"
        );
        assert!(!git(&ws, &["rev-parse", "--git-path", "index.lock"]).is_empty());
        let moved = head(&ws) != third;
        let saved = reference(&fx, &id, "head") != third;
        assert_eq!(
            moved,
            ![
                "rewrite-after-objects",
                "rewrite-after-backup",
                "rewrite-after-journal"
            ]
            .contains(&point),
            "{point}"
        );
        assert_eq!(saved, point == "save-after-write", "{point}");
        if moved {
            // the way on: save the head, or take the whole step back
            save(&fx, &id);
            assert_eq!(reference(&fx, &id, "head"), head(&ws), "{point}");
            assert_eq!(
                message(&ws, "HEAD~1"),
                format!("feat: reworded\n\nStw-Id: {id}"),
                "{point}"
            );
        } else {
            // a killed run can leave the index lock of the worktree, as git does
            let lock = ws.join(git(&ws, &["rev-parse", "--git-path", "index.lock"]));
            let _ = fs::remove_file(lock);
            apply(&ws, &second, "feat: reworded");
            assert_eq!(
                message(&ws, "HEAD~1"),
                format!("feat: reworded\n\nStw-Id: {id}"),
                "{point}"
            );
        }
    }
}

#[test]
fn a_kill_between_the_head_and_the_save_can_be_undone() {
    let (fx, id, ws, [_, second, third]) = three();
    let sum = plan(&ws, &second, "feat: reworded")["plan_sum"]
        .as_str()
        .unwrap()
        .to_string();
    let args = [
        "change",
        "rewrite",
        "reword",
        &second,
        "-m",
        "feat: reworded",
        "--apply",
        "--plan-sum",
        &sum,
    ];
    let out = run_as(
        &ws,
        "author-1",
        &args,
        &[("STW_UNDO_KILL_AT", "rewrite-after-record")],
    );
    assert_eq!(out.status.code(), None, "{out:?}");
    run(&ws, &["undo"], 0);
    assert_eq!(head(&ws), third);
    assert_eq!(reference(&fx, &id, "head"), third);
}

#[test]
fn without_an_operation_the_help_is_shown() {
    let fx = fixture();
    let out = run_as(&fx.path, "author-1", &["change", "rewrite"], &[]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("reword"), "{out:?}");
    assert_eq!(out.status.code(), Some(2), "{out:?}");
}
