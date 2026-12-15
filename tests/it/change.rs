//! `stw change` (stage 1): start, save, the overview, list and show, in throwaway repositories.
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

use crate::common::Fx;

pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    assert!(dir.is_absolute(), "unconfined");
    let out = Command::new("git")
        .current_dir(dir)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(["-c", "maintenance.auto=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

pub(crate) fn fixture() -> Fx {
    let fx = Fx::new();
    fs::write(fx.path.join("a"), "a\n").unwrap();
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "base"]);
    fx
}

pub(crate) fn stw(dir: &Path, args: &[&str]) -> Output {
    assert!(dir.is_absolute(), "unconfined");
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .stdin(Stdio::null())
        .arg("change")
        .args(args)
        .output()
        .unwrap()
}

pub(crate) fn json(dir: &Path, args: &[&str], exit: i32) -> Value {
    let mut args = args.to_vec();
    args.push("--json");
    let out = stw(dir, &args);
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

/// A directory with a `git` that runs `body` (sh) before the real one; returns the PATH to use.
pub(crate) fn fake_git(dir: &Path, body: &str) -> String {
    write_git(
        dir,
        &format!("{body}\nexec '{}' \"$@\"", real_git().display()),
    )
}

/// The same, with `before` and `after` around the real git for the calls whose arguments hold `op`.
pub(crate) fn fake_git_wrapping(dir: &Path, op: &str, before: &str, after: &str) -> String {
    let git = real_git();
    let git = git.display();
    write_git(
        dir,
        &format!(
            "case \"$*\" in *\"{op}\"*)\n{before}\n'{git}' \"$@\"\ncode=$?\n{after}\nexit $code;;\nesac\nexec '{git}' \"$@\""
        ),
    )
}

pub(crate) fn real_git() -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join("git"))
        .find(|p| p.is_file())
        .expect("git in PATH")
}

pub(crate) fn write_git(dir: &Path, body: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let file = dir.join("git");
    fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    format!("{}:{}", dir.display(), std::env::var("PATH").unwrap())
}

pub(crate) fn run_with_path(dir: &Path, args: &[&str], path: &str) -> Output {
    assert!(dir.is_absolute(), "unconfined");
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .env("PATH", path)
        .stdin(Stdio::null())
        .arg("change")
        .args(args)
        .output()
        .unwrap()
}

pub(crate) fn json_with_path(dir: &Path, args: &[&str], path: &str, exit: i32) -> Value {
    let mut args = args.to_vec();
    args.push("--json");
    let out = run_with_path(dir, &args, path);
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

pub(crate) fn lock_files(repo: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut dirs = vec![repo.join(".git/stw")];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.to_string_lossy().ends_with("lock") {
                out.push(path.display().to_string());
            }
        }
    }
    out
}

pub(crate) fn text(v: &Value) -> String {
    v.as_str()
        .unwrap_or_else(|| panic!("not a string: {v}"))
        .to_string()
}

/// (id, workspace) of a new change.
pub(crate) fn start(dir: &Path) -> (String, PathBuf) {
    let doc = json(dir, &["start", "--name", "work"], 0);
    (
        text(&doc["change"]["id"]),
        PathBuf::from(text(&doc["change"]["workspace"])),
    )
}

pub(crate) fn commit(ws: &Path, file: &str, content: &str, message: &str) -> String {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["add", "-A"]);
    git(ws, &["commit", "-qm", message]);
    git(ws, &["rev-parse", "HEAD"])
}

pub(crate) fn files(dir: &Path, out: &mut BTreeSet<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_none_or(|x| x != "flock") {
            out.insert(format!(
                "{} {:?}",
                path.display(),
                fs::read(&path).unwrap_or_default()
            ));
        }
    }
}

/// Everything a refused or read-only command must leave as it was.
pub(crate) fn state(fx: &Fx) -> (String, BTreeSet<String>, BTreeSet<String>) {
    let refs = git(&fx.path, &["for-each-ref"]);
    let mut own = BTreeSet::new();
    files(&fx.path.join(".git/stw"), &mut own);
    files(&fx.path.join(".git/info"), &mut own);
    let mut trees = BTreeSet::new();
    files(&fx.path.join(".worktrees"), &mut trees);
    (refs, own, trees)
}

pub(crate) fn reference(fx: &Fx, id: &str, leaf: &str) -> String {
    git(
        &fx.path,
        &["rev-parse", &format!("refs/stw/changes/{id}/{leaf}")],
    )
}

pub(crate) fn record(fx: &Fx, id: &str) -> Value {
    let blob = git(
        &fx.path,
        &["cat-file", "blob", &format!("refs/stw/changes/{id}/meta")],
    );
    serde_json::from_str(&blob).unwrap()
}

fn facts<'a>(record: &'a Value, kind: &str) -> Vec<&'a Value> {
    record["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["k"] == kind)
        .collect()
}

#[test]
fn start_creates_a_detached_workspace_and_no_branch() {
    let fx = fixture();
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let branches = git(&fx.path, &["for-each-ref", "refs/heads"]);
    let doc = json(&fx.path, &["start", "--name", "fix parser"], 0);
    assert_eq!(doc["schema_version"], 2);
    assert_eq!(doc["command"], "change start");
    assert_eq!(doc["outcome"], "done");
    assert_eq!(
        doc["writes"],
        serde_json::json!(["local-ref", "worktree", "file"])
    );
    assert!(doc["operation"].is_null() && doc["undo"].is_null());
    let id = text(&doc["change"]["id"]);
    assert_eq!(id.len(), 12, "{id}");
    assert!("GHJKMNPQRSTVWXYZ".contains(&id[..1]), "{id}");
    assert!(id
        .chars()
        .all(|c| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c)));
    assert_eq!(doc["change"]["name"], "fix parser");
    assert_eq!(doc["change"]["status"], "open");
    assert_eq!(doc["change"]["base"], head.as_str());
    let ws = PathBuf::from(text(&doc["change"]["workspace"]));
    assert_eq!(
        ws,
        fx.path.canonicalize().unwrap().join(".worktrees").join(&id)
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&ws, &["rev-parse", "--abbrev-ref", "HEAD"]), "HEAD");
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/heads"]), branches);
    assert_eq!(reference(&fx, &id, "head"), head);
    assert_eq!(record(&fx, &id)["id"], id.as_str());
    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    let marker = fs::read_to_string(admin.join("stw-change-marker")).unwrap();
    let common = fx.path.join(".git").canonicalize().unwrap();
    assert_eq!(marker, format!("stw-change\n{id}\n{}\n", common.display()));
    assert_eq!(git(&fx.path, &["status", "--porcelain"]), "");
    let next = text(&doc["next"][0]["command"]);
    assert_eq!(next, format!("stw change save {id}"));
}

#[test]
fn start_takes_a_base_and_a_dry_run_writes_nothing() {
    let fx = fixture();
    let first = git(&fx.path, &["rev-parse", "HEAD"]);
    commit(&fx.path, "b", "b\n", "second");
    let before = state(&fx);
    let plan = json(&fx.path, &["start", "--base", "HEAD~1", "--dry-run"], 0);
    assert_eq!(plan["outcome"], "planned");
    assert_eq!(plan["writes"], serde_json::json!([]));
    assert_eq!(plan["base"], first.as_str());
    assert_eq!(state(&fx), before);
    let doc = json(&fx.path, &["start", "--base", "HEAD~1"], 0);
    assert_eq!(doc["change"]["base"], first.as_str());
}

#[test]
fn a_refused_start_writes_nothing() {
    let fx = fixture();
    let before = state(&fx);
    for (args, exit, code) in [
        (vec!["start", "--base", "nope"], 1, "missing-rev"),
        (vec!["start", "--name", "two\nlines"], 2, "bad-name"),
        (
            vec!["start", "--dry-run", "--base", "nope"],
            1,
            "missing-rev",
        ),
    ] {
        let doc = json(&fx.path, &args, exit);
        assert_eq!(doc["outcome"], "refused", "{doc}");
        assert_eq!(doc["error"]["code"], code, "{doc}");
        assert!(text(&doc["error"]["next"]).starts_with("stw "), "{doc}");
        assert_eq!(doc["writes"], serde_json::json!([]));
    }
    assert_eq!(state(&fx), before);
    let outside = tempfile::tempdir().unwrap();
    let doc = json(outside.path(), &["start"], 2);
    assert_eq!(doc["error"]["code"], "not-a-repository");
}

#[test]
fn a_start_that_git_refuses_leaves_no_folder_and_no_ref() {
    let fx = fixture();
    git_config(&fx, "[filter \"x\"]\n\tsmudge = cat\n");
    let refs = git(&fx.path, &["for-each-ref"]);
    let doc = json(&fx.path, &["start"], 1);
    assert_eq!(doc["error"]["code"], "git-failed", "{doc}");
    assert_eq!(git(&fx.path, &["for-each-ref"]), refs);
    assert!(!fx.path.join(".worktrees").exists());
    let registered = fs::read_dir(fx.path.join(".git/worktrees")).map_or(0, |d| d.count());
    assert_eq!(registered, 0);
}

pub(crate) fn git_config(fx: &Fx, text: &str) {
    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(fx.path.join(".git/config"))
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
}

#[test]
fn save_records_commits_amends_and_rebases() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["outcome"], "done");
    assert_eq!(doc["kind"], "commit");
    assert_eq!(doc["previous_head"], base.as_str());
    assert_eq!(doc["change"]["head"], one.as_str());
    assert_eq!(doc["change"]["first_commit"], one.as_str());
    assert_eq!(doc["writes"], serde_json::json!(["local-ref", "file"]));
    assert_eq!(reference(&fx, &id, "head"), one);
    assert_eq!(doc["change"]["predecessors"], serde_json::json!([]));

    let again = json(&fx.path, &["save", &id], 0);
    assert_eq!(again["outcome"], "unchanged");
    assert_eq!(again["writes"], serde_json::json!([]));

    git(&ws, &["commit", "-q", "--amend", "-m", "one, reworded"]);
    let amended = git(&ws, &["rev-parse", "HEAD"]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "amend", "{doc}");
    assert_eq!(doc["change"]["predecessors"], serde_json::json!([one]));
    assert_eq!(reference(&fx, &id, "pred/1"), one);
    assert_eq!(reference(&fx, &id, "head"), amended);

    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "rebase", "{doc}");
    assert_eq!(doc["change"]["base"], onto.as_str());
    assert_eq!(
        doc["change"]["predecessors"],
        serde_json::json!([one, amended])
    );
    let edges = record(&fx, &id);
    let edges = facts(&edges, "edge");
    assert_eq!(edges.len(), 3);
    assert!(edges
        .iter()
        .all(|e| e["origin"] == "work" && e["supersedes"] == true && e["detected"] == false));
}

#[test]
fn save_keeps_a_commit_that_head_left_and_marks_a_foreign_head() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    let lost = commit(&ws, "lost", "l\n", "lost");
    git(&ws, &["checkout", "-q", "--detach", &base]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert_eq!(doc["change"]["predecessors"], serde_json::json!([lost]));
    assert_eq!(reference(&fx, &id, "pred/0"), lost);

    let other = commit(&fx.path, "other", "o\n", "not made here");
    git(&ws, &["checkout", "-q", "--detach", &other]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(doc["kind"], "move", "{doc}");
    let rec = record(&fx, &id);
    assert_eq!(facts(&rec, "edge").last().unwrap()["origin"], "foreign");
}

#[test]
fn save_without_an_id_works_inside_the_workspace_only() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    let doc = json(&fx.path, &["save"], 2);
    assert_eq!(doc["error"]["code"], "usage");
    let doc = json(&ws, &["save"], 0);
    assert_eq!(doc["change"]["id"], id.as_str());
    assert_eq!(reference(&fx, &id, "head"), one);
    // -C is `as if stw had been started there`
    let doc = json(&fx.path, &["save", "-C", ws.to_str().unwrap()], 0);
    assert_eq!(doc["outcome"], "unchanged");
}

#[test]
fn ids_are_read_tolerantly_and_refused_when_short_or_ambiguous() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let typed = id.to_lowercase().replace('1', "l").replace('0', "o");
    let doc = json(&fx.path, &["show", &typed[..6]], 0);
    assert_eq!(doc["change"]["id"], id.as_str());
    for bad in ["K7M", "chg-K7M3", "K7MU", "K7M39QW2X4TBX"] {
        let doc = json(&fx.path, &["show", bad], 2);
        assert_eq!(doc["error"]["code"], "bad-id", "{bad}");
    }
    let doc = json(&fx.path, &["show", "ZZZZZZZZZZZZ"], 1);
    assert_eq!(doc["error"]["code"], "not-found");
    assert_eq!(doc["error"]["next"], "stw change --all");
    // a second change with the same first four characters
    let twin = format!("{}{}", &id[..11], if id.ends_with('7') { "8" } else { "7" });
    for leaf in ["head", "meta"] {
        let value = reference(&fx, &id, leaf);
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/changes/{twin}/{leaf}"),
                &value,
            ],
        );
    }
    let doc = json(&fx.path, &["show", &id[..4]], 1);
    assert_eq!(doc["error"]["code"], "ambiguous-id", "{doc}");
    let message = text(&doc["error"]["message"]);
    assert!(
        message.contains(&id) && message.contains(&twin),
        "{message}"
    );
}

#[test]
fn a_refused_save_writes_nothing() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");

    let refused = |args: &[&str], code: &str| {
        let before = state(&fx);
        let doc = json(&fx.path, args, 1);
        assert_eq!(doc["outcome"], "refused", "{doc}");
        assert_eq!(doc["error"]["code"], code, "{doc}");
        assert_eq!(state(&fx), before, "{code}");
    };
    refused(&["save", &id, "--expect-head", &one], "moved-since");

    git(&ws, &["switch", "-qc", "topic"]);
    refused(&["save", &id], "workspace-on-branch");
    git(&ws, &["switch", "-q", "--detach"]);

    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    fs::write(admin.join("MERGE_HEAD"), format!("{base}\n")).unwrap();
    refused(&["save", &id], "operation-in-progress");
    fs::remove_file(admin.join("MERGE_HEAD")).unwrap();

    // the head ref moved without stw
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/head"), &one],
    );
    refused(&["save", &id], "moved-since");
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/head"), &base],
    );

    let marker = admin.join("stw-change-marker");
    let kept = fs::read(&marker).unwrap();
    fs::write(&marker, "stw-change\nZZZZZZZZZZZZ\nelsewhere\n").unwrap();
    refused(&["save", &id], "workspace-foreign");
    fs::remove_file(&marker).unwrap();
    refused(&["save", &id], "workspace-missing");
    fs::write(&marker, kept).unwrap();

    fs::rename(&ws, ws.with_extension("away")).unwrap();
    refused(&["save", &id], "workspace-missing");
}

#[test]
fn a_change_that_another_command_holds_is_busy() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(fx.path.join(format!(".git/stw/changes/{id}.flock")))
        .unwrap();
    lock.lock().unwrap();
    let before = state(&fx);
    let doc = json(&fx.path, &["save", &id], 1);
    assert_eq!(doc["error"]["code"], "change-busy", "{doc}");
    assert_eq!(state(&fx), before);
    lock.unlock().unwrap();
    assert_eq!(json(&fx.path, &["save", &id], 0)["outcome"], "done");
}

#[test]
fn a_save_dry_run_writes_nothing() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    let before = state(&fx);
    let doc = json(&fx.path, &["save", &id, "--dry-run"], 0);
    assert_eq!(doc["outcome"], "planned");
    assert_eq!(doc["kind"], "commit");
    assert_eq!(doc["new_head"], one.as_str());
    assert_eq!(state(&fx), before);
}

#[test]
fn the_overview_and_list_read_and_name_findings() {
    let fx = fixture();
    let empty = json(&fx.path, &[], 0);
    assert_eq!(empty["outcome"], "shown");
    assert_eq!(empty["changes"], serde_json::json!([]));
    assert_eq!(empty["next"][0]["command"], "stw change start");

    let (first, ws) = start(&fx.path);
    let (second, gone) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    fs::rename(&gone, gone.with_extension("away")).unwrap();
    let before = state(&fx);
    for args in [&[][..], &["list"][..]] {
        let doc = json(&fx.path, args, 0);
        assert_eq!(doc["changes"].as_array().unwrap().len(), 2, "{doc}");
        let codes: BTreeSet<_> = doc["findings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (text(&f["id"]), text(&f["code"])))
            .collect();
        assert_eq!(
            codes,
            BTreeSet::from([
                (first.clone(), "unsaved-commits".to_string()),
                (second.clone(), "workspace-missing".to_string()),
            ])
        );
        let next: Vec<_> = doc["next"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| text(&n["command"]))
            .collect();
        assert!(
            next.contains(&format!("stw change save {first}")),
            "{next:?}"
        );
    }
    // the workspace of a change sees the same repository
    assert_eq!(json(&ws, &[], 0)["changes"].as_array().unwrap().len(), 2);
    let out = stw(&fx.path, &[]);
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.starts_with("2 open changes\n"), "{shown}");
    assert!(
        shown.contains("UNSAVED") && shown.contains(&first),
        "{shown}"
    );
    assert!(shown.contains("findings\n"), "{shown}");
    assert_eq!(state(&fx), before);
}

/// The record layout of the accepted spike: a change that a slot holds, and a closed one.
#[test]
fn records_of_the_spike_are_read() {
    let fx = fixture();
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let (open, closed) = ("K7M39QW2X4TB", "P2WQ8F1C0D9E");
    for (namespace, id, status) in [
        ("changes", open, "published"),
        ("recovery", closed, "abandoned"),
    ] {
        let meta = serde_json::json!({"schema": 1, "id": id, "facts": [
            {"k": "name", "at": 1, "v": "from the spike"},
            {"k": "status", "at": 1, "v": status},
            {"k": "base", "at": 1, "v": head, "why": "start", "rev": "HEAD"},
            {"k": "published", "at": 2, "remote": "origin", "branch": "docs/cli", "sha": head},
        ]});
        let file = fx.path.join(".git/record.json");
        fs::write(&file, meta.to_string()).unwrap();
        let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
        for (leaf, value) in [("head", &head), ("meta", &blob)] {
            git(
                &fx.path,
                &[
                    "update-ref",
                    &format!("refs/stw/{namespace}/{id}/{leaf}"),
                    value,
                ],
            );
        }
    }
    let doc = json(&fx.path, &[], 0);
    assert_eq!(doc["changes"].as_array().unwrap().len(), 1, "{doc}");
    assert_eq!(doc["changes"][0]["published"]["branch"], "docs/cli");
    let doc = json(&fx.path, &["--all"], 0);
    assert_eq!(doc["changes"][1]["status"], "abandoned", "{doc}");
    let doc = json(&fx.path, &["show", "p2wq"], 0);
    assert_eq!(doc["change"]["name"], "from the spike");
    let doc = json(&fx.path, &["save", closed], 1);
    assert_eq!(doc["error"]["code"], "change-closed", "{doc}");
}

#[test]
fn parallel_starts_get_their_own_workspaces() {
    let fx = fixture();
    let started: Vec<(String, PathBuf)> = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..8).map(|_| scope.spawn(|| start(&fx.path))).collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    let ids: BTreeSet<_> = started.iter().map(|s| s.0.clone()).collect();
    assert_eq!(ids.len(), 8);
    let doc = json(&fx.path, &[], 0);
    assert_eq!(doc["changes"].as_array().unwrap().len(), 8);
    assert_eq!(doc["findings"], serde_json::json!([]), "{doc}");
    let exclude = fs::read_to_string(fx.path.join(".git/info/exclude")).unwrap_or_default();
    assert!(exclude.lines().any(|l| l == ".worktrees/"), "{exclude}");
}

#[test]
fn a_submodule_repository_gets_its_workspace_inside_itself() {
    let inner = fixture();
    let outer = fixture();
    git(
        &outer.path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            inner.path.to_str().unwrap(),
            "sub",
        ],
    );
    let sub = outer.path.join("sub").canonicalize().unwrap();
    let (id, ws) = start(&sub);
    assert_eq!(ws, sub.join(".worktrees").join(&id));
    assert_eq!(json(&ws, &[], 0)["changes"][0]["id"], id.as_str());
}

#[test]
fn help_says_what_reads_and_what_changes() {
    let fx = fixture();
    let help = |args: &[&str]| String::from_utf8(stw(&fx.path, args).stdout).unwrap();
    assert!(help(&["--help"]).starts_with("Reads "));
    assert!(help(&["--help"]).contains("`abandon` closes a change"));
    assert!(help(&["start", "--help"]).starts_with("Changes "));
    assert!(help(&["save", "--help"]).starts_with("Changes "));
    assert!(help(&["list", "--help"]).starts_with("Reads "));
    assert!(help(&["show", "--help"]).starts_with("Reads "));
    for command in ["land", "abandon", "reopen"] {
        assert!(help(&[command, "--help"]).starts_with("Changes the repository:"));
    }
    assert!(help(&["publish", "--help"]).starts_with("Changes GitHub"));
    assert!(help(&["publish", "--help"]).contains("(no undo)"));
}

#[test]
fn broken_records_and_orphaned_workspaces_are_findings_not_failures() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let (other, _) = start(&fx.path);
    // a start that was interrupted before its refs: marker without a record
    for leaf in ["head", "meta"] {
        git(
            &fx.path,
            &["update-ref", "-d", &format!("refs/stw/changes/{id}/{leaf}")],
        );
    }
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{other}/meta"),
            &head,
        ],
    );
    let doc = json(&fx.path, &[], 0);
    assert_eq!(doc["changes"], serde_json::json!([]), "{doc}");
    let codes: BTreeSet<_> = doc["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (text(&f["id"]), text(&f["code"])))
        .collect();
    assert_eq!(
        codes,
        BTreeSet::from([
            (id, "workspace-without-change".to_string()),
            (other.clone(), "unreadable-record".to_string()),
        ])
    );
    let doc = json(&fx.path, &["show", &other], 1);
    assert_eq!(doc["error"]["code"], "unreadable-record");
}

#[test]
fn tidy_apply_leaves_the_workspace_of_a_change() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    let manifests = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["tidy", "apply", "--offline", "--root"])
        .arg(&fx.path)
        .arg("--manifest-dir")
        .arg(manifests.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(ws.join("a").is_file());
    assert_eq!(json(&fx.path, &[], 0)["findings"], serde_json::json!([]));
}

#[test]
fn a_refused_start_leaves_nothing_and_no_start_leaves_a_lock_file() {
    let fx = fixture();
    let bin = tempfile::tempdir().unwrap();
    let path = fake_git(
        bin.path(),
        r#"case "$*" in *"worktree add"*) echo no >&2; exit 1;; esac"#,
    );
    let doc = json_with_path(&fx.path, &["start"], &path, 1);
    assert_eq!(doc["error"]["code"], "git-failed", "{doc}");
    assert!(!fx.path.join(".worktrees").exists());
    assert_eq!(lock_files(&fx.path), Vec::<String>::new());
    assert_eq!(json(&fx.path, &[], 0)["findings"], serde_json::json!([]));

    let (id, ws) = start(&fx.path);
    commit(&ws, "b", "b\n", "b");
    json(&ws, &["save"], 0);
    assert_eq!(lock_files(&fx.path), Vec::<String>::new(), "{id}");
}

#[test]
fn only_one_worktree_add_runs_at_a_time() {
    let fx = fixture();
    let bin = tempfile::tempdir().unwrap();
    let seen = bin.path().join("seen");
    let busy = bin.path().join("busy");
    let path = fake_git_wrapping(
        bin.path(),
        "worktree add",
        &format!(
            "mkdir '{busy}' 2>/dev/null || echo overlap >> '{seen}'\nsleep 0.3",
            busy = busy.display(),
            seen = seen.display()
        ),
        &format!("rmdir '{}' 2>/dev/null", busy.display()),
    );
    std::thread::scope(|scope| {
        let runs: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| json_with_path(&fx.path, &["start"], &path, 0)))
            .collect();
        for run in runs {
            run.join().unwrap();
        }
    });
    assert!(!seen.exists(), "two `git worktree add` overlapped");
}

#[test]
fn expect_head_needs_the_full_commit_id() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let base = git(&ws, &["rev-parse", "HEAD"]);
    commit(&ws, "b", "b\n", "b");
    let doc = json(&fx.path, &["save", &id, "--expect-head", &base[..12]], 2);
    assert_eq!(doc["error"]["code"], "short-sha", "{doc}");
    json(&fx.path, &["save", &id, "--expect-head", &base], 0);
}
