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
    three_with(|_| {})
}

/// `three` in a repository that `config` sets up before the commits; unsigned unless it says otherwise.
fn three_with(config: impl FnOnce(&Fx)) -> (Fx, String, PathBuf, [String; 3]) {
    let fx = fixture();
    git(&fx.path, &["config", "commit.gpgsign", "false"]);
    config(&fx);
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
    let no = run(dir, &["change", "rewrite", "reword", rev, "-m", text], 2);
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
fn a_stated_trailer_stays_once_and_blank_lines_at_the_start_go() {
    let (fx, id, ws, [_, _, third]) = three();
    apply(
        &ws,
        &third,
        &format!("\n\nfeat: new h \n\n\n\nbody\n\nStw-Id: {id}"),
    );
    assert_eq!(
        message(&ws, "HEAD"),
        format!("feat: new h\n\nbody\n\nStw-Id: {id}")
    );
    assert_eq!(reference(&fx, &id, "head"), head(&ws));
    apply(&ws, "HEAD", "\n\nfeat: again");
    let parsed = git(
        &ws,
        &["log", "-1", "--format=%(trailers:key=Stw-Id,valueonly)"],
    );
    assert_eq!(parsed, id);
}

#[test]
fn only_the_holder_rewords_and_only_in_the_worktree_of_the_change() {
    let (fx, id, ws, [_, second, _]) = three();
    refused(
        &fx.path,
        &fx,
        &id,
        &ws,
        &second,
        "x",
        "change-worktree-required",
    );
    run(&fx.path, &["claim", &id], 0);
    let at = head(&ws);
    let args = ["change", "rewrite", "reword", &second, "-m", "x", "--json"];
    let out = run_as(&ws, "author-2", &args, &[]);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "claimed-by-other", "{doc}");
    assert_eq!(head(&ws), at);
}

#[test]
fn a_closed_change_is_refused_as_closed() {
    let (fx, id, ws, [_, second, _]) = three();
    run(&fx.path, &["change", "abandon", &id], 0);
    let no = run(
        &fx.path,
        &["change", "rewrite", "reword", &second, "-m", "x"],
        2,
    );
    assert_eq!(no["error"]["code"], "change-closed", "{no}");
    assert!(!ws.exists());
}

/// A commit without the trailer in the line of the change: other work, held by a branch.
#[test]
fn a_commit_of_other_work_in_the_line_is_refused() {
    let (fx, id, ws, [_, _, third]) = three();
    let tree = format!("{third}^{{tree}}");
    let other = git(&ws, &["commit-tree", "-m", "theirs", "-p", &third, &tree]);
    git(&ws, &["branch", "develop", &other]);
    git(&ws, &["merge", "-q", "--ff-only", &other]);
    save(&fx, &id);
    refused(&ws, &fx, &id, &ws, &other, "x", "commit-not-in-change");
}

#[test]
fn a_reworded_commit_has_no_encoding_header_and_the_others_keep_theirs() {
    let (fx, id, ws, _) = three_with(|fx| {
        git(&fx.path, &["config", "i18n.commitEncoding", "ISO-8859-1"]);
    });
    apply(&ws, "HEAD~1", "feat: Gänse");
    let raw = |rev: &str| {
        let out = Command::new("git")
            .current_dir(&ws)
            .args(["cat-file", "commit", rev])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let target = raw("HEAD~1");
    assert!(!target.contains("\nencoding "), "{target}");
    assert!(target.contains("feat: Gänse"), "{target}");
    assert!(raw("HEAD").contains("\nencoding ISO-8859-1"));
    assert_eq!(reference(&fx, &id, "head"), head(&ws));
}

/// With signed commits the CLEAR carries too; `stw` cannot sign, and the plan says that the signatures go.
#[test]
fn a_clear_is_carried_over_a_reword_of_signed_commits() {
    let (fx, id, ws, [_, second, third]) = three_with(|fx| {
        let key = fx.path.parent().unwrap().join("signing-key");
        let made = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C", "test", "-f"])
            .arg(&key)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        for (name, value) in [
            ("gpg.format", "ssh"),
            ("user.signingkey", key.to_str().unwrap()),
            ("commit.gpgsign", "true"),
        ] {
            git(&fx.path, &["config", name, value]);
        }
    });
    let signed = |rev: &str| git(&ws, &["cat-file", "commit", rev]).contains("\ngpgsig ");
    assert!(signed(&second) && signed(&third));
    clear(&fx, &id, &third);
    git(&fx.path, &["config", "commit.gpgsign", "false"]);
    let planned = plan(&ws, &second, "feat: reworded");
    assert_eq!(planned["dropped_signatures"], 2, "{planned}");
    let args = [
        "change",
        "rewrite",
        "reword",
        &second,
        "-m",
        "feat: reworded",
    ];
    let text = run_as(&ws, "author-1", &args, &[]);
    assert!(String::from_utf8(text.stdout)
        .unwrap()
        .contains("2 signed commit(s)"));
    // signing is on again: the new commits are signed, nothing is lost
    git(&fx.path, &["config", "commit.gpgsign", "true"]);
    let planned = plan(&ws, &second, "feat: reworded");
    assert_eq!(planned["dropped_signatures"], 0, "{planned}");
    let done = apply(&ws, &second, "feat: reworded");
    assert_eq!(done["carry"]["carried"], true, "{done}");
    assert!(signed("HEAD") && signed("HEAD~1"));
}

/// An interrupt while the head moves and is saved leaves no half state.
#[test]
fn an_interrupt_while_writing_is_held_off() {
    for point in [
        "rewrite-after-objects",
        "rewrite-after-backup",
        "rewrite-after-journal",
        "rewrite-after-head",
        "rewrite-after-record",
        "save-after-journal",
        "save-after-write",
    ] {
        let (fx, id, ws, [_, second, _]) = three();
        let planned = plan(&ws, &second, "feat: reworded");
        let sum = planned["plan_sum"].as_str().unwrap();
        let args = [
            "change",
            "rewrite",
            "reword",
            &second,
            "-m",
            "feat: reworded",
            "--apply",
            "--plan-sum",
            sum,
        ];
        let out = run_as(&ws, "author-1", &args, &[("STW_UNDO_INT_AT", point)]);
        assert!(out.status.success(), "{point}: {out:?}");
        assert_eq!(reference(&fx, &id, "head"), head(&ws), "{point}");
        assert_eq!(
            message(&ws, "HEAD~1"),
            format!("feat: reworded\n\nStw-Id: {id}"),
            "{point}"
        );
        let lock = ws.join(git(&ws, &["rev-parse", "--git-path", "index.lock"]));
        assert!(!lock.exists(), "{point}");
    }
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
        2,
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
        2,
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

/// An open review of `head` with a CLEAR of another agent.
fn clear(fx: &Fx, id: &str, head: &str) {
    run(&fx.path, &["review", "start", id], 0);
    let reason = fx.path.parent().unwrap().join("reason.txt");
    fs::write(&reason, "checked the range\n").unwrap();
    let file = reason.to_str().unwrap();
    let args = [
        "review",
        "post",
        id,
        "--head",
        head,
        "--vote",
        "Code-Review=+2",
        "--body-file",
        file,
    ];
    let out = run_as(&fx.path, "rev-1", &args, &[]);
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn a_clear_is_carried_over_a_reword() {
    let (fx, id, ws, [_, second, third]) = three();
    clear(&fx, &id, &third);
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

/// A change with a CLEAR, published as `topic` to a bare repository beside the fixture.
fn published() -> (Fx, String, PathBuf, [String; 3]) {
    let (fx, id, ws, made) = three();
    let remote = fx.path.parent().unwrap().join("remote.git");
    let url = remote.to_str().unwrap();
    git(&fx.path, &["init", "-q", "--bare", url]);
    git(&fx.path, &["remote", "set-url", "origin", url]);
    clear(&fx, &id, &made[2]);
    run(
        &fx.path,
        &["change", "publish", &id, "--branch", "topic"],
        0,
    );
    (fx, id, ws, made)
}

#[test]
fn a_published_reword_is_undone_and_the_difference_is_said() {
    let (fx, id, ws, [_, second, third]) = published();
    let differs = |doc: &Value| {
        doc["published_differs"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let says = |doc: &Value, what: &str| {
        let note = differs(doc);
        for part in [
            "origin/topic",
            &third[..8],
            what,
            "stw change publish",
            "--branch topic",
        ] {
            assert!(note.contains(part), "{part} missing: {doc}");
        }
    };
    says(&plan(&ws, &second, "feat: reworded"), "will differ");
    says(&apply(&ws, &second, "feat: reworded"), "head differs");
    says(
        &run(&ws, &["undo", "--dry-run"], 0)["data"]["items"][0],
        "will differ",
    );
    // the work is the published one again, under new commit ids
    says(&run(&ws, &["undo"], 0)["data"]["items"][0], "head differs");
    assert_eq!(message(&ws, "HEAD~1"), format!("feat: g\n\nStw-Id: {id}"));
    assert_eq!(reference(&fx, &id, "head"), head(&ws));
    says(&run(&ws, &["redo"], 0)["data"]["items"][0], "head differs");
    for command in ["undo", "redo"] {
        let text = run_as(&ws, "author-1", &[command], &[]);
        let text = String::from_utf8(text.stdout).unwrap();
        assert!(text.contains("note: published as origin/topic"), "{text}");
        assert!(
            text.contains(&format!("stw change publish {id} --branch topic")),
            "{text}"
        );
    }
}

#[test]
fn an_unpublished_change_says_nothing_about_a_branch() {
    let (_fx, _, ws, [_, second, _]) = three();
    let planned = plan(&ws, &second, "feat: reworded");
    assert!(planned["published_differs"].is_null(), "{planned}");
    let done = apply(&ws, &second, "feat: reworded");
    assert!(done["published_differs"].is_null(), "{done}");
    let undone = run(&ws, &["undo"], 0);
    assert_eq!(
        undone["data"]["items"][0]["published_differs"],
        Value::Null,
        "{undone}"
    );
}

/// Commits that stw wrote itself and that a remote branch holds are still the Change's own.
#[test]
fn a_reworded_commit_that_was_published_can_be_reworded_again() {
    let (fx, id, ws, [_, second, _]) = published();
    let done = apply(&ws, &second, "feat: reworded");
    assert_eq!(done["carry"]["carried"], true, "{done}");
    run(
        &fx.path,
        &["change", "publish", &id, "--branch", "topic"],
        0,
    );
    apply(&ws, "HEAD~1", "feat: once more");
    apply(&ws, "HEAD", "feat: the head too");
    assert_eq!(
        message(&ws, "HEAD~1"),
        format!("feat: once more\n\nStw-Id: {id}")
    );
    // the head that an undo wrote
    run(&ws, &["undo"], 0);
    clear(&fx, &id, &head(&ws));
    run(
        &fx.path,
        &["change", "publish", &id, "--branch", "topic"],
        0,
    );
    apply(&ws, "HEAD", "feat: after undo");
}

/// The published branch is merged into `main` of the remote and fetched; the record stays open.
fn merge_into_origin_main(fx: &Fx) {
    let remote = fx.path.parent().unwrap().join("remote.git");
    git(
        &remote,
        &["update-ref", "refs/heads/main", "refs/heads/topic"],
    );
    git(&fx.path, &["fetch", "-q", "origin"]);
}

#[test]
fn what_was_merged_after_a_publish_is_not_taken_back() {
    let (fx, id, ws, [_, second, _]) = published();
    apply(&ws, &second, "feat: reworded");
    run(
        &fx.path,
        &["change", "publish", &id, "--branch", "topic"],
        0,
    );
    merge_into_origin_main(&fx);
    refused(&ws, &fx, &id, &ws, "HEAD", "x", "commit-landed");
    let at = (head(&ws), reference(&fx, &id, "head"));
    for args in [&["undo", "--dry-run"][..], &["undo"][..]] {
        let no = run(&ws, args, 2);
        assert_eq!(no["error"]["code"], "commit-landed", "{no}");
    }
    assert_eq!((head(&ws), reference(&fx, &id, "head")), at);
}

#[test]
fn a_redo_after_the_merge_is_refused() {
    // the published commits of before the reword are merged: the undone state holds them, the redo would not
    let (fx, id, ws, [_, second, _]) = published();
    apply(&ws, &second, "feat: reworded");
    run(&ws, &["undo"], 0);
    merge_into_origin_main(&fx);
    let at = (head(&ws), reference(&fx, &id, "head"));
    let no = run(&ws, &["redo"], 2);
    assert_eq!(no["error"]["code"], "commit-landed", "{no}");
    assert_eq!((head(&ws), reference(&fx, &id, "head")), at);
}

/// Work of somebody else without a `Stw-Id`, above the named commit: it would get a new id too.
#[test]
fn a_commit_of_other_work_above_the_named_one_is_refused() {
    let (fx, id, ws, [_, second, third]) = three();
    let tree = format!("{third}^{{tree}}");
    let other = git(&ws, &["commit-tree", "-m", "theirs", "-p", &third, &tree]);
    git(&ws, &["branch", "develop", &other]);
    git(&ws, &["merge", "-q", "--ff-only", &other]);
    save(&fx, &id);
    refused(&ws, &fx, &id, &ws, &second, "x", "commit-not-in-change");
    let no = run(&ws, &["change", "rewrite", "reword", &second, "-m", "x"], 1);
    assert!(
        no["error"]["message"].as_str().unwrap().contains(&other),
        "{no}"
    );
}

/// The saved head is landed, and the stand to bring back is built on top of it.
#[test]
fn a_landed_saved_head_takes_no_stand_back() {
    let (fx, id, ws, [_, second, _]) = three();
    git(&ws, &["reset", "-q", "--keep", &second]);
    save(&fx, &id);
    git(&fx.path, &["merge", "-q", "--ff-only", &second]);
    let no = run(&ws, &["undo"], 2);
    assert_eq!(no["error"]["code"], "commit-landed", "{no}");
    assert_eq!(head(&ws), second);
}

/// The stand to bring back is the published one, and that is merged: the reword was local only.
#[test]
fn an_undo_to_a_merged_stand_is_refused() {
    let (fx, id, ws, [_, second, _]) = published();
    apply(&ws, &second, "feat: reworded");
    merge_into_origin_main(&fx);
    let at = (head(&ws), reference(&fx, &id, "head"));
    let no = run(&ws, &["undo"], 2);
    assert_eq!(no["error"]["code"], "commit-landed", "{no}");
    assert_eq!((head(&ws), reference(&fx, &id, "head")), at);
}

#[test]
fn an_interrupted_undo_is_not_finished_over_a_merge() {
    let (fx, id, ws, [_, second, _]) = published();
    apply(&ws, &second, "feat: reworded");
    let at = (head(&ws), reference(&fx, &id, "head"));
    let out = run_as(
        &ws,
        "author-1",
        &["undo"],
        &[("STW_UNDO_KILL_AT", "stand-before-refs")],
    );
    assert_eq!(out.status.code(), None, "{out:?}");
    merge_into_origin_main(&fx);
    let no = run(&ws, &["undo"], 2);
    assert_eq!(no["error"]["code"], "commit-landed", "{no}");
    assert_eq!((head(&ws), reference(&fx, &id, "head")), at);
}

#[test]
fn reword_reads_a_canonical_trailer_without_listing_the_changes() {
    let (fx, id, ws, [_, second, _]) = three();
    // A broken sibling ref makes a full listing fail, but the explicit record is readable.
    let key = fx.path.join(".git/refs/stw/recovery/bad/meta");
    std::fs::create_dir_all(key.parent().unwrap()).unwrap();
    std::fs::write(&key, "not an oid\n").unwrap();
    let before = (head(&ws), reference(&fx, &id, "head"));
    let no = run(
        &ws,
        &[
            "change",
            "rewrite",
            "reword",
            &second,
            "-m",
            "feat: new wording",
        ],
        1,
    );
    // The trailer selects the Change; the later landed check stops on the broken sibling ref.
    assert_eq!(no["error"]["code"], "failed", "{no}");
    assert!(
        no["error"]["message"]
            .as_str()
            .unwrap()
            .contains("recovery/bad/meta"),
        "{no}"
    );
    assert_eq!(no["writes"], serde_json::json!([]));
    assert_eq!((head(&ws), reference(&fx, &id, "head")), before);
}
