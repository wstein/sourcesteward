//! `stw undo` and `stw redo` in the worktree of a change: an unsaved `change commit` and `change absorb` move only the
//! detached HEAD back; a saved stand, another worktree and a moved HEAD are refused.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use super::change::{commit, fake_git, fixture, gcommit, git, json, run_with_path, start};
use crate::common::Fx;

fn top(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    assert!(dir.is_absolute(), "unconfined");
    let mut c = Command::new(env!("CARGO_BIN_EXE_stw"));
    c.current_dir(dir).stdin(Stdio::null()).args(args);
    c.envs(env.iter().copied());
    c.output().unwrap()
}

/// `stw <args> --json` in `dir`; asserts the exit code.
fn run(dir: &Path, args: &[&str], exit: i32) -> Value {
    let mut a = args.to_vec();
    a.push("--json");
    let o = top(dir, &a, &[]);
    assert_eq!(o.status.code(), Some(exit), "{a:?}: {o:?}");
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{e}: {o:?}"))
}

fn head(ws: &Path) -> String {
    git(ws, &["rev-parse", "HEAD"])
}

/// A change with one saved commit.
fn saved() -> (Fx, String, PathBuf) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "one\ntwo\nthree\n", "feat: f");
    json(&fx.path, &["save", &id], 0);
    (fx, id, ws)
}

fn absorb(ws: &Path) -> Value {
    let plan = json(ws, &["absorb"], 0);
    let sum = plan["plan_sum"].as_str().unwrap().to_string();
    json(ws, &["absorb", "--apply", "--plan-sum", &sum], 0)
}

/// Stage a change of the second line of `f` and fold it.
fn fold(ws: &Path) -> Value {
    fs::write(ws.join("f"), "one\nTWO\nthree\n").unwrap();
    git(ws, &["add", "f"]);
    absorb(ws)
}

#[test]
fn older_binaries_do_not_see_the_records_of_a_worktree_head() {
    let (fx, _id, ws) = saved();
    fold(&ws);
    run(&ws, &["undo"], 0);
    let dir = fx.path.join(".git/stw/journal");
    let names: Vec<String> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json"))
        .collect();
    // every record of a HEAD move ends in `.head.json`, which a stw that only knows branches does not read
    assert!(
        !names.is_empty() && names.iter().all(|n| n.ends_with(".head.json")),
        "{names:?}"
    );
    // nor does it sweep their holds: they are not below refs/stw/op/
    assert!(git(&fx.path, &["for-each-ref", "refs/stw/op"]).is_empty());
    assert!(!git(&fx.path, &["for-each-ref", "refs/stw/op-head"]).is_empty());
}

#[test]
fn after_undo_and_a_new_commit_land_sees_one_work_head() {
    for folded in [false, true] {
        let (fx, id, ws) = saved();
        if folded {
            fold(&ws);
        } else {
            commit(&ws, "g", "g\n", "feat: g");
        }
        run(&ws, &["undo"], 0);
        git(&ws, &["reset", "-q", "--hard"]);
        commit(&ws, "h", "h\n", "feat: h");
        json(&fx.path, &["save", &id], 0);
        let plan = json(&fx.path, &["land", &id, "--into", "main", "--dry-run"], 0);
        assert_eq!(
            plan["data"]["items"][0]["changes"][0]["landing"]["work_heads"],
            serde_json::json!([head(&ws)]),
            "{folded}: {plan}"
        );
    }
}

#[test]
fn the_first_saved_stand_is_refused_and_nothing_moves() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "f", "one\ntwo\nthree\n", "feat: f");
    fold(&ws);
    json(&fx.path, &["save", &id], 0);
    let at = head(&ws);
    let no = run(&ws, &["undo"], 2);
    assert_eq!(no["error"]["code"], "saved-since", "{no}");
    assert_eq!(
        no["error"]["next"][0]["command"],
        format!("stw change show {id}"),
        "{no}"
    );
    assert_eq!(head(&ws), at);
}

#[test]
fn another_worktree_a_moved_head_a_branch_and_an_operation_are_refused() {
    let (fx, _id, ws) = saved();
    let done = fold(&ws);
    let op = done["operation"].as_str().unwrap().to_string();
    let at = head(&ws);
    for args in [
        &["undo", op.as_str()][..],
        &["undo", op.as_str(), "--force"][..],
    ] {
        let no = run(&fx.path, args, 2);
        assert_eq!(no["error"]["code"], "foreign-operation", "{no}");
    }
    assert_eq!(head(&ws), at);

    let marker = PathBuf::from(git(&ws, &["rev-parse", "--git-dir"])).join("MERGE_HEAD");
    fs::write(&marker, format!("{at}\n")).unwrap();
    let no = run(&ws, &["undo"], 2);
    assert_eq!(no["error"]["code"], "operation-in-progress", "{no}");
    fs::remove_file(&marker).unwrap();

    git(&ws, &["switch", "-qc", "side"]);
    let no = run(&ws, &["undo"], 2);
    assert_eq!(no["error"]["code"], "worktree-on-branch", "{no}");
    git(&ws, &["switch", "-q", "--detach"]);

    gcommit(&ws, "h", "h\n", "plain git");
    let moved = head(&ws);
    let no = run(&ws, &["undo"], 2);
    assert_eq!(no["error"]["code"], "moved-since", "{no}");
    assert_eq!(head(&ws), moved);
}

#[test]
fn an_interrupted_undo_is_finished_by_the_next_one() {
    for step in ["after-prepare", "after-refs"] {
        let (_fx, _id, ws) = saved();
        let before = head(&ws);
        fold(&ws);
        let o = top(&ws, &["undo"], &[("STW_UNDO_KILL_AT", step)]);
        assert!(!o.status.success(), "{o:?}");
        run(&ws, &["undo"], 0);
        assert_eq!(head(&ws), before, "{step}");
        run(&ws, &["redo"], 0);
    }
}

#[test]
fn undo_of_an_absorb_returns_the_head_before_the_fold() {
    let (_fx, _id, ws) = saved();
    let before = head(&ws);
    let done = fold(&ws);
    let op = done["operation"]
        .as_str()
        .unwrap_or_else(|| panic!("{done}"));
    assert_eq!(done["way_back"], format!("stw undo {op}"), "{done}");
    let folded = head(&ws);
    run(&ws, &["undo", op], 0);
    assert_eq!(head(&ws), before);
    assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "f");
    run(&ws, &["redo"], 0);
    assert_eq!(head(&ws), folded);
}

#[test]
fn undo_of_a_commit_moves_only_head_and_redo_puts_it_back() {
    let (_fx, _id, ws) = saved();
    let before = head(&ws);
    fs::write(ws.join("g"), "g\n").unwrap();
    git(&ws, &["add", "g"]);
    let done = json(&ws, &["commit", "-m", "feat: g"], 0);
    let after = head(&ws);
    let op = done["operation"]
        .as_str()
        .unwrap_or_else(|| panic!("{done}"));
    assert_eq!(done["undo"], format!("stw undo {op}"), "{done}");
    fs::write(ws.join("staged"), "s\n").unwrap();
    git(&ws, &["add", "staged"]);
    fs::write(ws.join("f"), "edited\n").unwrap();
    fs::write(ws.join("loose"), "l\n").unwrap();

    run(&ws, &["undo"], 0);
    assert_eq!(head(&ws), before);
    assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "g\nstaged");
    assert_eq!(git(&ws, &["diff", "--name-only"]), "f");
    assert_eq!(fs::read_to_string(ws.join("f")).unwrap(), "edited\n");

    run(&ws, &["redo"], 0);
    assert_eq!(head(&ws), after);
    assert_eq!(fs::read_to_string(ws.join("loose")).unwrap(), "l\n");
}

#[test]
fn undo_of_an_amend_returns_the_commit_before_it() {
    let (_fx, _id, ws) = saved();
    let first = commit(&ws, "g", "g\n", "feat: g");
    fs::write(ws.join("g"), "g2\n").unwrap();
    git(&ws, &["add", "g"]);
    json(&ws, &["commit", "--amend", "-m", "feat: g2"], 0);
    run(&ws, &["undo"], 0);
    assert_eq!(head(&ws), first);
    assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "g");
}

#[test]
fn a_commit_killed_in_the_middle_leaves_a_readable_record_and_changes_nothing_else() {
    let (fx, _id, ws) = saved();
    let dir = fx.path.join(".git/fake");
    fs::create_dir_all(&dir).unwrap();
    let path = fake_git(
        &dir,
        &format!(
            "case \"$*\" in *' commit '*) '{}' \"$@\"; kill -9 $PPID; exit 1;; esac",
            super::change::real_git().display()
        ),
    );
    fs::write(ws.join("g"), "g\n").unwrap();
    git(&ws, &["add", "g"]);
    let out = run_with_path(&ws, &["commit", "-m", "feat: g"], &path);
    assert!(!out.status.success(), "{out:?}");
    let at = head(&ws);
    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    let lock = admin.join("index.lock");
    let pending = admin.join("stw-commit-pending");
    assert_eq!(git(&ws, &["show", "HEAD:g"]), "g");
    assert!(lock.exists());
    assert!(!Command::new("git")
        .current_dir(&ws)
        .args(["commit", "-m", "reverse"])
        .output()
        .unwrap()
        .status
        .success());
    fs::write(ws.join("g"), "later edit").unwrap();
    json(&ws, &["save"], 0);
    assert!(!pending.exists());
    assert!(!lock.exists());
    assert_eq!(head(&ws), at);
    assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(git(&ws, &["diff", "--name-only"]), "g");
    assert_eq!(fs::read_to_string(ws.join("g")).unwrap(), "later edit");
    let ops = run(&ws, &["oplog", "operations"], 0);
    let prepared: Vec<_> = ops["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["state"] == "prepared" && item["command"] == "commit")
        .collect();
    assert_eq!(prepared.len(), 1, "{ops}");
    run(&ws, &["undo"], 2);
    assert_eq!(head(&ws), at);
}

/// Commit on a topic branch of the main worktree and fold a change of `m` into that commit: an operation on a branch.
fn absorb_in_main(fx: &Fx) {
    git(&fx.path, &["switch", "-q", "-c", "topic"]);
    commit(&fx.path, "m", "one\n", "main: m");
    fs::write(fx.path.join("m"), "two\n").unwrap();
    git(&fx.path, &["add", "m"]);
    let plan = run(&fx.path, &["change", "absorb"], 0);
    let sum = plan["plan_sum"].as_str().unwrap().to_string();
    run(
        &fx.path,
        &["change", "absorb", "--apply", "--plan-sum", &sum],
        0,
    );
}

#[test]
fn a_commit_in_another_worktree_does_not_end_the_redo_of_a_branch() {
    let (fx, _id, ws) = saved();
    absorb_in_main(&fx);
    let folded = head(&fx.path);
    run(&fx.path, &["undo"], 0);
    commit(&ws, "g", "g\n", "feat: g");
    run(&fx.path, &["redo"], 0);
    assert_eq!(head(&fx.path), folded);
    // nor does an interrupted undo of that worktree stop an undo here, also with --force
    let o = top(&ws, &["undo"], &[("STW_UNDO_KILL_AT", "after-prepare")]);
    assert!(!o.status.success(), "{o:?}");
    run(&fx.path, &["undo", "--force"], 0);
}

#[test]
fn two_worktrees_take_turns_and_only_their_own_commit_ends_the_redo() {
    let (fx, _id, one) = saved();
    let (_, two) = start(&fx.path);
    let first = commit(&one, "g", "g\n", "feat: g");
    run(&one, &["undo"], 0);
    let second = commit(&two, "h", "h\n", "feat: h");
    run(&one, &["redo"], 0);
    assert_eq!(head(&one), first);
    run(&two, &["undo"], 0);
    run(&one, &["undo"], 0);
    run(&two, &["redo"], 0);
    assert_eq!(head(&two), second);
    run(&one, &["redo"], 0);
    assert_eq!(head(&one), first);

    let undone = run(&one, &["undo"], 0)["operation"]
        .as_str()
        .unwrap()
        .to_string();
    git(&one, &["reset", "-q", "--hard"]);
    commit(&one, "i", "i\n", "feat: i");
    run(&one, &["undo"], 0);
    let no = run(&one, &["redo", &undone], 2);
    assert_eq!(no["error"]["code"], "moved-since", "{no}");
}

#[test]
fn an_amend_undone_and_redone_leaves_one_work_head() {
    for redo in [false, true] {
        let (fx, id, ws) = saved();
        let first = commit(&ws, "g", "g\n", "feat: g");
        fs::write(ws.join("g"), "g2\n").unwrap();
        git(&ws, &["add", "g"]);
        json(&ws, &["commit", "--amend", "-m", "feat: g2"], 0);
        let amended = head(&ws);
        run(&ws, &["undo"], 0);
        if redo {
            run(&ws, &["redo"], 0);
        }
        assert_eq!(head(&ws), if redo { &amended } else { &first }.as_str());
        git(&ws, &["reset", "-q", "--hard"]);
        commit(&ws, "h", "h\n", "feat: h");
        json(&fx.path, &["save", &id], 0);
        let plan = json(&fx.path, &["land", &id, "--into", "main", "--dry-run"], 0);
        assert_eq!(
            plan["data"]["items"][0]["changes"][0]["landing"]["work_heads"],
            serde_json::json!([head(&ws)]),
            "{redo}: {plan}"
        );
    }
}

#[test]
fn an_older_saved_stand_is_refused_too() {
    let (fx, id, ws) = saved();
    let op = fold(&ws)["operation"].as_str().unwrap().to_string();
    let folded = head(&ws);
    json(&fx.path, &["save", &id], 0);
    commit(&ws, "g", "g\n", "feat: g");
    json(&fx.path, &["save", &id], 0);
    git(&ws, &["reset", "-q", "--hard", &folded]);
    let no = run(&ws, &["undo", &op], 2);
    assert_eq!(no["error"]["code"], "saved-since", "{no}");
    assert_eq!(head(&ws), folded);
}

/// A commit that `save` kept beside the work head is a recorded stand as well: the operation that made it is not
/// undone.
#[test]
fn a_head_that_save_kept_is_not_taken_back() {
    let (fx, id, ws) = saved();
    let done = fold(&ws);
    let op = done["operation"].as_str().unwrap().to_string();
    let kept = head(&ws);
    // another line of work from below the folded commit becomes the work head, the folded one is kept
    git(&ws, &["reset", "-q", "--hard", "HEAD~1"]);
    commit(&ws, "h", "h\n", "feat: h");
    json(&fx.path, &["save", &id], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    assert_ne!(shown["data"]["change"]["head"], kept.as_str(), "{shown}");
    let predecessors = super::change::predecessors(&fx, &id);
    assert!(predecessors.contains(&kept), "{shown}");
    git(&ws, &["checkout", "-q", "--detach", &kept]);
    let no = run(&ws, &["undo", &op], 2);
    assert_eq!(no["error"]["code"], "saved-since", "{no}");
    assert_eq!(head(&ws), kept);
}

#[test]
fn worktree_commit_recovers_a_missing_lock_after_head_moved_for_save_and_commit() {
    for save in [false, true] {
        let (fx, _id, ws) = saved();
        let dir = fx.path.join(".git/fake");
        fs::create_dir_all(&dir).unwrap();
        let path = fake_git(
            &dir,
            &format!(
                "case \"$*\" in *' commit '*) '{}' \"$@\"; kill -9 $PPID; exit 1;; esac",
                super::change::real_git().display()
            ),
        );
        fs::write(ws.join("f"), "committed").unwrap();
        let out = run_with_path(&ws, &["commit", "-m", "feat: f"], &path);
        assert!(!out.status.success());
        assert_eq!(git(&ws, &["show", "HEAD:f"]), "committed");
        let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
        fs::remove_file(admin.join("index.lock")).unwrap();
        fs::write(ws.join("f"), "later edit").unwrap();
        let published = head(&ws);
        if save {
            json(&ws, &["save"], 0);
            assert_eq!(head(&ws), published);
            assert_eq!(git(&ws, &["show", "HEAD:f"]), "committed");
            assert_eq!(git(&ws, &["diff", "--name-only"]), "f");
        } else {
            json(&ws, &["commit", "-m", "fix: later"], 0);
            assert_eq!(git(&ws, &["rev-parse", "HEAD^"]), published);
            assert_eq!(git(&ws, &["show", "HEAD:f"]), "later edit");
        }
        assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "");
        assert_eq!(fs::read_to_string(ws.join("f")).unwrap(), "later edit");
        for name in ["index.lock", "stw-commit-pending", "stw-commit-index"] {
            assert!(!admin.join(name).exists(), "{name}");
        }
    }
}

#[test]
fn worktree_commit_detects_an_interruption_after_the_lock_was_removed_and_git_committed() {
    let (fx, _id, ws) = saved();
    let dir = fx.path.join(".git/fake");
    fs::create_dir_all(&dir).unwrap();
    let path = fake_git(
        &dir,
        &format!(
            "case \"$*\" in *' commit '*) '{}' \"$@\"; kill -9 $PPID; exit 1;; esac",
            super::change::real_git().display()
        ),
    );
    fs::write(ws.join("f"), "committed").unwrap();
    let out = run_with_path(&ws, &["commit", "-m", "feat: f"], &path);
    assert!(!out.status.success());
    assert_eq!(git(&ws, &["show", "HEAD:f"]), "committed");
    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    fs::remove_file(admin.join("index.lock")).unwrap();
    fs::write(ws.join("another"), "later").unwrap();
    git(&ws, &["add", "another"]);
    git(&ws, &["commit", "-qm", "ordinary Git"]);
    let at = head(&ws);
    let bytes = fs::read(admin.join("index")).unwrap();
    let refused = json(&ws, &["save"], 2);
    assert_eq!(refused["error"]["code"], "commit-interrupted");
    let message = refused["error"]["message"].as_str().unwrap();
    for hint in [
        admin.to_str().unwrap(),
        "stw-commit-index",
        "stw-commit-pending",
        "remove",
    ] {
        assert!(message.contains(hint), "{message}");
    }
    assert_eq!(head(&ws), at);
    assert_eq!(fs::read(admin.join("index")).unwrap(), bytes);
    let refused = json(&ws, &["commit", "-m", "retry"], 2);
    assert_eq!(refused["error"]["code"], "commit-interrupted");
    let message = refused["error"]["message"].as_str().unwrap();
    for hint in [
        admin.to_str().unwrap(),
        "stw-commit-index",
        "stw-commit-pending",
        "remove",
    ] {
        assert!(message.contains(hint), "{message}");
    }
    assert_eq!(head(&ws), at);
    assert_eq!(fs::read(admin.join("index")).unwrap(), bytes);
    assert!(admin.join("stw-commit-pending").is_file());
}

#[test]
fn worktree_commit_recovers_before_head_moves_and_preserves_a_later_edit() {
    let (fx, _id, ws) = saved();
    let dir = fx.path.join(".git/fake");
    fs::create_dir_all(&dir).unwrap();
    let path = fake_git(
        &dir,
        "case \"$*\" in *' commit '*) kill -9 $PPID; exit 1;; esac",
    );
    let before = head(&ws);
    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    let bytes = fs::read(admin.join("index")).unwrap();
    fs::write(ws.join("f"), "first").unwrap();
    let killed = run_with_path(&ws, &["commit", "-m", "feat: first"], &path);
    assert!(!killed.status.success());
    assert!(admin.join("stw-commit-pending").exists());
    assert_eq!(head(&ws), before);
    assert_eq!(fs::read(admin.join("index")).unwrap(), bytes);
    fs::write(ws.join("f"), "later").unwrap();
    json(&ws, &["commit", "-m", "feat: later"], 0);
    assert_eq!(git(&ws, &["show", "HEAD:f"]), "later");
    assert!(!admin.join("index.lock").exists());
    assert!(!admin.join("stw-commit-pending").exists());
}

#[test]
fn worktree_commit_after_undo_uses_the_matching_staged_bytes() {
    let (_fx, _id, ws) = saved();
    let before = head(&ws);
    fs::write(ws.join("g"), "g").unwrap();
    git(&ws, &["add", "g"]);
    json(&ws, &["commit", "-m", "feat: g"], 0);
    run(&ws, &["undo"], 0);
    assert_eq!(head(&ws), before);
    assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "g");
    json(&ws, &["commit", "-m", "feat: once more"], 0);
    assert_eq!(git(&ws, &["show", "HEAD:g"]), "g");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
}

#[test]
fn worktree_commit_waits_for_orphaned_git_before_recovering() {
    let (fx, _id, ws) = saved();
    let dir = fx.path.join(".git/fake");
    fs::create_dir_all(&dir).unwrap();
    let path = fake_git(
        &dir,
        &format!(
            "case \"$*\" in *' commit '*) exec </dev/null >/dev/null 2>&1; kill -9 $PPID; \
             for i in $(seq 1 200); do test -e '{}/exit' && break; sleep 0.05; done; exit 1;; esac",
            dir.display()
        ),
    );
    fs::write(ws.join("f"), "first").unwrap();
    let out = run_with_path(&ws, &["commit", "-m", "feat: still running"], &path);
    assert!(!out.status.success());
    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    let blocked = json(&ws, &["save"], 2);
    assert_eq!(blocked["error"]["code"], "commit-interrupted");
    assert!(admin.join("index.lock").exists());
    fs::write(dir.join("exit"), "done").unwrap();
    let lease = fs::File::open(admin.join("stw-commit-pending")).unwrap();
    lease.lock().unwrap();
    drop(lease);
    json(&ws, &["commit", "-m", "feat: next"], 0);
    assert!(!admin.join("index.lock").exists());
    assert_eq!(git(&ws, &["show", "HEAD:f"]), "first");
}
