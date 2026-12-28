//! A ref that exists and cannot be read: `status` says so instead of "unborn, everything new", and the writing
//! commands refuse. A dangling link stands for the shared volume where `lstat` finds a file that `open` does not.
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

use crate::changes::change::{git, json, start};
use crate::changes::change_close::repo;
use crate::common::{tree_snapshot, Fx};

/// The loose refs as they are on disk; a broken link is read as a link.
fn refs_on_disk(dir: &Path) -> Vec<(PathBuf, String)> {
    let mut out = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_symlink() {
                out.push((path.clone(), format!("{:?}", fs::read_link(&path).unwrap())));
            } else if path.is_dir() {
                dirs.push(path);
            } else {
                out.push((path.clone(), fs::read_to_string(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

const MAIN: &str = "refs/heads/main";

/// `a` is what `packed-refs` holds after `pack`; `main` ends at the head with a loose file and a reflog.
fn packed_repo() -> (Fx, String) {
    let fx = repo();
    git(&fx.path, &["pack-refs", "--all"]);
    let head = git(&fx.path, &["rev-parse", MAIN]);
    // the loose file that a later update leaves next to the same packed value
    fs::write(fx.path.join(".git").join(MAIN), format!("{head}\n")).unwrap();
    (fx, head)
}

/// Put a broken `kind` in place of the loose file of `name`.
fn break_ref(git_dir: &Path, name: &str, kind: &str) {
    let file = git_dir.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let _ = fs::remove_file(&file);
    match kind {
        "dangling" => symlink("/nonexistent/stw-test", &file).unwrap(),
        "loop" => symlink(file.file_name().unwrap(), &file).unwrap(),
        "empty" => fs::write(&file, "").unwrap(),
        "garbage" => fs::write(&file, "not a ref\n").unwrap(),
        "directory" => fs::create_dir(&file).unwrap(),
        "gone" => {}
        other => panic!("{other}"),
    }
}

fn run(dir: &Path, args: &[&str]) -> Output {
    assert!(dir.is_absolute(), "unconfined");
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .stdin(Stdio::null())
        .args(args)
        .output()
        .unwrap()
}

/// The row of the one repository of `status --json`.
fn row(dir: &Path) -> Value {
    let root = dir.to_str().unwrap();
    let out = run(dir, &["status", "--offline", "--json", "--root", root]);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    doc["data"]["repos"][0].clone()
}

fn text(dir: &Path, args: &[&str]) -> String {
    String::from_utf8(run(dir, args).stdout).unwrap()
}

/// Run the proposed command as the person would.
fn sh(command: &str) {
    let out = Command::new("sh").arg("-c").arg(command).output().unwrap();
    assert!(out.status.success(), "{command}: {out:?}");
}

fn known(row: &Value) -> Vec<(String, String)> {
    row["broken_refs"][0]["known"]
        .as_array()
        .unwrap()
        .iter()
        .map(|k| {
            (
                k["source"].as_str().unwrap().into(),
                k["value"].as_str().unwrap().into(),
            )
        })
        .collect()
}

#[test]
fn every_broken_form_is_reported_and_the_proposed_command_repairs_it() {
    for (kind, reason, moves) in [
        ("dangling", "cannot be opened", false),
        ("loop", "cannot be opened", true),
        ("empty", "is empty", true),
        ("garbage", "no object name", true),
    ] {
        let (fx, head) = packed_repo();
        break_ref(&fx.path.join(".git"), MAIN, kind);
        if kind == "dangling" {
            // Git does not resolve it, while gix takes `packed-refs`: the check must not follow gix
            let git = Command::new("git")
                .current_dir(&fx.path)
                .args(["rev-parse", "--verify", "-q", MAIN])
                .output()
                .unwrap();
            assert!(!git.status.success(), "{git:?}");
            let gix = gix::open(&fx.path).unwrap();
            assert_eq!(gix.head_id().unwrap().to_string(), head);
        }
        let before = refs_on_disk(&fx.path.join(".git/refs"));
        let r = row(&fx.path);
        let found = &r["broken_refs"][0];
        assert_eq!(found["ref"], MAIN, "{kind}: {r}");
        assert_eq!(found["head"], true, "{kind}: {r}");
        assert!(
            found["reason"].as_str().unwrap().contains(reason),
            "{kind}: {r}"
        );
        assert_eq!(
            known(&r),
            [
                ("packed-refs".into(), head.clone()),
                ("reflog".into(), head.clone())
            ]
        );
        assert!(r["attention"]
            .as_array()
            .unwrap()
            .contains(&"ref-unreadable".into()));
        let repair = found["repair"].as_str().unwrap();
        let zero = "0".repeat(40);
        let old = if moves { &head } else { &zero };
        assert!(
            repair.ends_with(&format!("update-ref {MAIN} {head} {old}")),
            "{repair}"
        );
        assert_eq!(repair.contains(" && mv -n "), moves, "{kind}: {repair}");
        let message = found["message"].as_str().unwrap();
        assert!(message.contains("Do not commit") && message.contains("Read it again first"));
        // status writes nothing
        assert_eq!(refs_on_disk(&fx.path.join(".git/refs")), before, "{kind}");

        sh(repair);
        assert_eq!(git(&fx.path, &["rev-parse", MAIN]), head, "{kind}");
        assert_eq!(
            row(&fx.path)["broken_refs"],
            serde_json::json!([]),
            "{kind}"
        );
    }
}

#[test]
fn the_text_says_unreadable_instead_of_unborn_with_everything_new() {
    let (fx, head) = packed_repo();
    break_ref(&fx.path.join(".git"), MAIN, "dangling");
    let root = fx.path.to_str().unwrap();
    for long in [false, true] {
        let mut args = vec!["status", "--offline", "--root", root];
        if long {
            args.push("--long");
        }
        let out = text(&fx.path, &args);
        assert!(
            out.contains("ref unreadable, not unborn: do not commit"),
            "{out}"
        );
        assert!(
            out.contains(&format!("{MAIN} exists but cannot be read")),
            "{out}"
        );
        assert!(out.contains(&head), "{out}");
        assert!(
            !out.contains("no commit yet") && !out.contains("changes: "),
            "{out}"
        );
    }
    let out = text(&fx.path, &["status", "--offline", "."]);
    assert!(out.contains("(ref unreadable)  do not commit"), "{out}");
    assert!(
        out.contains(&format!("{MAIN} exists but cannot be read")),
        "{out}"
    );
    assert!(
        !out.contains("(unborn)") && !out.contains("staged"),
        "{out}"
    );
}

#[test]
fn values_that_differ_are_both_named_and_no_command_is_proposed() {
    let (fx, old) = packed_repo();
    fs::write(fx.path.join("b"), "b\n").unwrap();
    git(&fx.path, &["add", "b"]);
    git(&fx.path, &["commit", "-qm", "b"]);
    let new = git(&fx.path, &["rev-parse", MAIN]);
    break_ref(&fx.path.join(".git"), MAIN, "dangling");
    let r = row(&fx.path);
    assert_eq!(
        known(&r),
        [("packed-refs".into(), old), ("reflog".into(), new)]
    );
    assert_eq!(r["broken_refs"][0]["repair"], Value::Null, "{r}");
    let message = r["broken_refs"][0]["message"].as_str().unwrap();
    assert!(
        message.contains("differ") && !message.contains("update-ref"),
        "{message}"
    );
}

#[test]
fn a_reflog_alone_proves_a_ref_that_has_no_file() {
    for kind in ["gone", "directory"] {
        let fx = repo();
        let head = git(&fx.path, &["rev-parse", MAIN]);
        break_ref(&fx.path.join(".git"), MAIN, kind);
        let r = row(&fx.path);
        assert_eq!(known(&r), [("reflog".into(), head.clone())], "{kind}: {r}");
        sh(r["broken_refs"][0]["repair"].as_str().unwrap());
        assert_eq!(git(&fx.path, &["rev-parse", MAIN]), head);
    }
}

#[test]
fn a_missing_object_or_an_unreadable_source_gets_no_command() {
    let fx = repo();
    break_ref(&fx.path.join(".git"), MAIN, "empty");
    let missing = "0123456789012345678901234567890123456789";
    fs::remove_file(fx.path.join(".git/logs").join(MAIN)).unwrap();
    fs::write(
        fx.path.join(".git/packed-refs"),
        format!("{missing} {MAIN}\n"),
    )
    .unwrap();
    let r = row(&fx.path);
    assert_eq!(r["broken_refs"][0]["repair"], Value::Null, "{r}");
    assert!(
        r.to_string().contains("object of that value is missing"),
        "{r}"
    );

    let (fx, _) = packed_repo();
    break_ref(&fx.path.join(".git"), MAIN, "empty");
    break_ref(&fx.path.join(".git/logs"), MAIN, "dangling");
    let r = row(&fx.path);
    assert_eq!(r["broken_refs"][0]["repair"], Value::Null, "{r}");
    assert!(r.to_string().contains("reflog cannot be read"), "{r}");
}

#[test]
fn a_branch_that_was_never_born_is_not_reported() {
    let none = |dir: &Path| {
        let r = row(dir);
        assert_eq!(r["broken_refs"], serde_json::json!([]), "{r}");
        assert!(!r["attention"]
            .as_array()
            .unwrap()
            .contains(&"ref-unreadable".into()));
    };
    // a fresh repository
    let fx = Fx::new();
    none(&fx.path);
    // an orphan branch next to commits, and one that was deleted
    let fx = repo();
    git(&fx.path, &["symbolic-ref", "HEAD", "refs/heads/new"]);
    none(&fx.path);
    git(&fx.path, &["branch", "gone", "main"]);
    git(&fx.path, &["branch", "-qD", "gone"]);
    git(&fx.path, &["symbolic-ref", "HEAD", "refs/heads/gone"]);
    none(&fx.path);
    // `topic/x` makes `topic` a directory
    git(&fx.path, &["branch", "topic/x", "main"]);
    git(&fx.path, &["symbolic-ref", "HEAD", "refs/heads/topic"]);
    none(&fx.path);
    // `leaf/x` cannot exist beside the branch `leaf`
    git(&fx.path, &["branch", "leaf", "main"]);
    git(&fx.path, &["symbolic-ref", "HEAD", "refs/heads/leaf/x"]);
    none(&fx.path);
    // and a packed branch without a loose file resolves
    let fx = repo();
    git(&fx.path, &["pack-refs", "--all"]);
    none(&fx.path);
}

#[test]
fn reftable_refs_are_not_looked_at() {
    let tmp = crate::common::tempdir();
    let dir = tmp.path().canonicalize().unwrap().join("r");
    let out = Command::new("git")
        .args(["init", "-q", "--ref-format=reftable", "-b", "main"])
        .arg(&dir)
        .output()
        .unwrap();
    if !out.status.success() {
        return; // git before 2.45
    }
    // what would count as evidence in the files format
    let log = dir.join(".git/logs").join(MAIN);
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    let id = "0123456789012345678901234567890123456789";
    fs::write(&log, format!("{id} {id} T <t@example.com> 1 +0000\tx\n")).unwrap();
    fs::write(dir.join(".git/HEAD"), format!("ref: {MAIN}\n")).unwrap();
    let out = run(
        &dir,
        &[
            "status",
            "--offline",
            "--json",
            "--root",
            dir.to_str().unwrap(),
        ],
    );
    assert!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["data"]["repos"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["broken_refs"] == serde_json::json!([])),
        "{out:?}"
    );
}

#[test]
fn a_linked_worktree_reads_the_refs_of_the_common_directory() {
    let fx = repo();
    let tmp = crate::common::tempdir();
    let wt = tmp.path().canonicalize().unwrap().join("wt");
    git(
        &fx.path,
        &["worktree", "add", "-q", "-b", "side", wt.to_str().unwrap()],
    );
    // the empty file also makes the repository unreadable: the reason is still told
    for (kind, cell) in [
        ("dangling", "(ref unreadable)"),
        ("empty", "could not be decoded"),
    ] {
        break_ref(&fx.path.join(".git"), "refs/heads/side", kind);
        let out = text(&wt, &["status", "--offline", "."]);
        assert!(
            out.contains("refs/heads/side exists but cannot be read"),
            "{out}"
        );
        assert!(out.contains(cell), "{kind}: {out}");
    }
}

#[test]
fn the_upstream_of_the_branch_is_looked_at() {
    let fx = repo();
    let head = git(&fx.path, &["rev-parse", MAIN]);
    let tracking = "refs/remotes/origin/main";
    git(
        &fx.path,
        &["update-ref", "--create-reflog", tracking, &head],
    );
    git(&fx.path, &["config", "branch.main.remote", "origin"]);
    git(&fx.path, &["config", "branch.main.merge", MAIN]);
    break_ref(&fx.path.join(".git"), tracking, "dangling");
    let r = row(&fx.path);
    assert_eq!(r["broken_refs"][0]["ref"], tracking, "{r}");
    assert_eq!(r["broken_refs"][0]["head"], false, "{r}");
    // sync refuses before it fetches or moves anything
    let out = run(
        &fx.path,
        &[
            "sync",
            "--offline",
            "--json",
            "--root",
            fx.path.to_str().unwrap(),
        ],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{doc}");
    assert_eq!(doc["repos"][0]["result"], "error", "{doc}");
    assert!(doc["repos"][0]["reason"]
        .as_str()
        .unwrap()
        .contains("exists but cannot be read"));
}

#[test]
fn the_writing_change_commands_refuse_with_the_same_text() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    let head = crate::changes::change::commit(&ws, "one", "one\n", "one");
    let base = git(&fx.path, &["rev-parse", MAIN]);
    json(&ws, &["save"], 0);
    break_ref(&fx.path.join(".git"), MAIN, "empty");
    let message = row(&fx.path)["broken_refs"][0]["message"]
        .as_str()
        .unwrap()
        .to_string();
    let before = tree_snapshot(&fx.path.join(".git/refs"));
    let refused = |dir: &PathBuf, args: &[&str]| {
        let doc = json(dir, args, 1);
        assert_eq!(doc["error"]["code"], "ref-unreadable", "{args:?}: {doc}");
        assert_eq!(doc["error"]["message"], message.as_str(), "{args:?}");
        assert_eq!(
            tree_snapshot(&fx.path.join(".git/refs")),
            before,
            "{args:?}: {doc}"
        );
    };
    refused(&fx.path, &["save", &id]);
    refused(&fx.path, &["land", &id]);
    refused(&fx.path, &["land", &id, "--into", "main"]);
    refused(
        &fx.path,
        &[
            "prepare",
            &id,
            "--into",
            MAIN,
            "--expect-head",
            &head,
            "--expect-target",
            &base,
        ],
    );
    // HEAD of the main work tree is the base of a new change
    refused(&fx.path, &["start", "--name", "next"]);
    // a commit needs the branch HEAD stands on, and a change worktree is detached
    refused(&fx.path, &["commit", "-m", "x"]);
}

#[test]
fn the_commands_to_paste_quote_the_path_and_the_branch() {
    let tmp = crate::common::tempdir();
    let base = tmp.path().canonicalize().unwrap();
    let dir = base.join("sp ace'q\" $(touch pwned-dir)");
    let elsewhere = base.join("elsewhere");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(&elsewhere).unwrap();
    let branch = "x;id>pwned;$(touch${IFS}pwned)";
    let name = format!("refs/heads/{branch}");
    git(&dir, &["init", "-q", "-b", "main"]);
    git(&dir, &["commit", "-qm", "a", "--allow-empty"]);
    git(&dir, &["checkout", "-q", "-b", branch]);
    let head = git(&dir, &["rev-parse", "HEAD"]);
    break_ref(&dir.join(".git"), &name, "empty");
    let r = row(&dir);
    let found = &r["broken_refs"][0];
    let message = found["message"].as_str().unwrap();
    let start = message.find("(`git -C ").expect("a command with -C") + 2;
    let read = &message[start..start + message[start..].find("`;").unwrap()];
    // pasted elsewhere, both commands ask the repository and run nothing of the names
    let paste = |command: &str| {
        Command::new("sh")
            .current_dir(&elsewhere)
            .arg("-c")
            .arg(command)
            .output()
            .unwrap()
    };
    let out = paste(read);
    assert!(!out.status.success(), "{read}: {out:?}");
    let out = paste(found["repair"].as_str().unwrap());
    assert!(out.status.success(), "{out:?}");
    let out = paste(read);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), head, "{out:?}");
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    assert!(!dir.join("pwned").exists() && !base.join("pwned-dir").exists());
}

#[test]
fn a_command_pasted_late_leaves_a_ref_that_is_readable_again() {
    for (kind, packed, code) in [
        ("dangling", true, 128),
        ("dangling", false, 128),
        ("empty", true, 1),
        ("empty", false, 1),
    ] {
        let (fx, head) = packed_repo();
        let git_dir = fx.path.join(".git");
        if !packed {
            fs::remove_file(git_dir.join("packed-refs")).unwrap();
        }
        break_ref(&git_dir, MAIN, kind);
        let repair = row(&fx.path)["broken_refs"][0]["repair"]
            .as_str()
            .unwrap()
            .to_string();
        // the ref is back, with one more commit, before the command is pasted
        let tree = format!("{head}^{{tree}}");
        let newer = git(
            &fx.path,
            &["commit-tree", "-p", &head, "-m", "newer", &tree],
        );
        let file = git_dir.join(MAIN);
        fs::remove_file(&file).unwrap();
        fs::write(&file, format!("{newer}\n")).unwrap();
        let out = Command::new("sh").arg("-c").arg(&repair).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{repair}: {out:?}");
        assert_eq!(
            git(&fx.path, &["rev-parse", MAIN]),
            newer,
            "{kind} {packed}"
        );
    }
}

#[test]
fn the_commands_repair_a_broken_ref_without_a_packed_entry() {
    for kind in ["dangling", "loop", "empty", "garbage"] {
        let (fx, head) = packed_repo();
        fs::remove_file(fx.path.join(".git/packed-refs")).unwrap();
        break_ref(&fx.path.join(".git"), MAIN, kind);
        sh(row(&fx.path)["broken_refs"][0]["repair"].as_str().unwrap());
        assert_eq!(git(&fx.path, &["rev-parse", MAIN]), head, "{kind}");
    }
}

#[test]
fn a_directory_that_cannot_be_searched_is_not_a_missing_ref() {
    use std::os::unix::fs::PermissionsExt;
    let fx = repo();
    let heads = fx.path.join(".git/refs/heads");
    let mode = |m| fs::set_permissions(&heads, fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    if fs::symlink_metadata(heads.join("main")).is_ok() {
        mode(0o755);
        return; // root reads through the permissions
    }
    let r = row(&fx.path);
    mode(0o755);
    let found = &r["broken_refs"][0];
    assert!(
        found["reason"]
            .as_str()
            .is_some_and(|s| s.contains("stat on its file fails")),
        "{r}"
    );
    assert_eq!(found["repair"], Value::Null, "{r}");
}

#[test]
fn an_unreadable_packed_refs_is_named_as_the_reason() {
    let fx = repo();
    break_ref(&fx.path.join(".git"), MAIN, "gone");
    break_ref(&fx.path.join(".git"), "packed-refs", "dangling");
    let r = row(&fx.path);
    let found = &r["broken_refs"][0];
    let reason = found["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("packed-refs cannot be read"), "{r}");
    assert!(!reason.contains("no packed-refs entry"), "{r}");
    assert_eq!(found["repair"], Value::Null, "{r}");
}

#[test]
fn a_file_that_an_interrupted_run_moved_away_is_reported_and_the_command_puts_it_back() {
    let (fx, old) = packed_repo();
    fs::write(fx.path.join("b"), "b\n").unwrap();
    git(&fx.path, &["add", "b"]);
    git(&fx.path, &["commit", "-qm", "b"]);
    let new = git(&fx.path, &["rev-parse", MAIN]);
    let aside = fx.path.join(".git/stw/stale-refs");
    fs::create_dir_all(&aside).unwrap();
    fs::rename(
        fx.path.join(".git").join(MAIN),
        aside.join("refs%2Fheads%2Fmain.7.0"),
    )
    .unwrap();
    fs::write(fx.path.join(".git/refs/heads/main.lock"), "").unwrap();
    assert_eq!(git(&fx.path, &["rev-parse", MAIN]), old);
    let r = row(&fx.path);
    assert!(r["attention"]
        .as_array()
        .unwrap()
        .contains(&"ref-unreadable".into()));
    sh(r["broken_refs"][0]["repair"].as_str().unwrap());
    assert_eq!(git(&fx.path, &["rev-parse", MAIN]), new);
    assert!(!fx.path.join(".git/refs/heads/main.lock").exists());
    assert_eq!(row(&fx.path)["broken_refs"], serde_json::json!([]));
}

/// `packed-refs` alone would answer for `main`, but the loose file that was moved aside may hold a newer value: the
/// commands that write refuse until it is back or gone.
#[test]
fn change_commands_refuse_while_a_packed_branch_has_a_file_moved_aside() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    fs::write(ws.join("work"), "work\n").unwrap();
    git(&ws, &["add", "work"]);
    git(&ws, &["commit", "-qm", "work"]);
    json(&ws, &["save", &id], 0);
    git(&fx.path, &["pack-refs", "--all"]);
    let head = git(&fx.path, &["rev-parse", MAIN]);
    assert!(!fx.path.join(".git").join(MAIN).exists());
    // A directory at the loose ref path still falls back to the packed value; exercise that case while
    // the moved-aside file exists.
    fs::create_dir_all(fx.path.join(".git").join(MAIN)).unwrap();
    let aside = fx.path.join(".git/stw/stale-refs");
    fs::create_dir_all(&aside).unwrap();
    let moved = aside.join("refs%2Fheads%2Fmain.1.0");
    fs::write(&moved, format!("{head}\n")).unwrap();

    for (dir, args) in [
        (&fx.path, vec!["start", "--name", "another"]),
        (&ws, vec!["save", id.as_str()]),
        (
            &fx.path,
            vec!["land", id.as_str(), "--into", "main", "--dry-run"],
        ),
    ] {
        let before = tree_snapshot(&fx.path.join(".git"));
        let report = json(dir, &args, 1);
        assert_eq!(
            report["error"]["code"], "ref-unreadable",
            "{args:?} {report}"
        );
        assert_eq!(tree_snapshot(&fx.path.join(".git")), before, "{args:?}");
    }

    fs::remove_file(moved).unwrap();
    json(&fx.path, &["start", "--name", "another"], 0);
}
