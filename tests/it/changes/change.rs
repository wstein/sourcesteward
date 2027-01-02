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
        // a clone (submodule) has no identity of its own, and a host may have no global git config
        .env("GIT_AUTHOR_NAME", "T")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "T")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .args(["-c", "maintenance.auto=false"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// The real path of `p`, which may not exist (its folder is resolved): stw prints and git lists real paths, while a
/// fixture below a linked `TMPDIR` (macOS: /var -> /private/var) is given by the link.
pub(crate) fn real(p: &Path) -> PathBuf {
    match (p.parent().map(Path::canonicalize), p.file_name()) {
        (Some(Ok(dir)), Some(name)) => dir.join(name),
        _ => p.to_path_buf(),
    }
}

pub(crate) fn fixture() -> Fx {
    let fx = Fx::new();
    fs::write(fx.path.join("a"), "a\n").unwrap();
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "base"]);
    fx
}

fn caller(args: &[&str]) -> Option<(&'static str, &'static str)> {
    match args.first().copied()? {
        "start" => Some(("STW_ACTOR", "human")),
        "restack" | "rebase" | "save" | "prepare" | "publish" => Some(("STW_ACTOR", "script")),
        _ => None,
    }
}

/// `commit` and `amend` are commands of their own; everything else here is `stw change`.
fn group(args: &[&str]) -> &'static [&'static str] {
    match args.first() {
        Some(&("commit" | "amend" | "reword")) => &[],
        _ => &["change"],
    }
}

pub(crate) fn stw(dir: &Path, args: &[&str]) -> Output {
    assert!(dir.is_absolute(), "unconfined");
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .envs(caller(args))
        .stdin(Stdio::null())
        .args(group(args))
        .args(args)
        .output()
        .unwrap()
}

/// A named start creates a claim. Fixtures for subsequent reviews and claims need it released.
fn release_start(dir: &Path, args: &[&str], doc: &Value) {
    if args.first() == Some(&"start") && doc["outcome"] == "done" {
        let id = text(&doc["change"]["id"]);
        let released = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(dir)
            .args(["claim", &id, "--as", "human", "--release"])
            .output()
            .unwrap();
        assert!(released.status.success(), "{released:?}");
    }
}

pub(crate) fn json(dir: &Path, args: &[&str], exit: i32) -> Value {
    let mut args = args.to_vec();
    let at = args.iter().position(|a| *a == "--").unwrap_or(args.len());
    args.insert(at, "--json");
    let out = stw(dir, &args);
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    release_start(dir, &args, &doc);
    doc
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
        .envs(caller(args))
        .stdin(Stdio::null())
        .args(group(args))
        .args(args)
        .output()
        .unwrap()
}

pub(crate) fn json_with_path(dir: &Path, args: &[&str], path: &str, exit: i32) -> Value {
    let mut args = args.to_vec();
    args.push("--json");
    let out = run_with_path(dir, &args, path);
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    release_start(dir, &args, &doc);
    doc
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

/// (id, worktree) of a new change.
pub(crate) fn start(dir: &Path) -> (String, PathBuf) {
    let doc = json(dir, &["start", "--name", "work"], 0);
    (
        text(&doc["change"]["id"]),
        PathBuf::from(text(&doc["change"]["worktree"])),
    )
}

/// Make `branch` the target of the Change `id`, as a user does: set it as durable, then `rebase --onto`.
/// A missing branch is created at the base of the Change.
pub(crate) fn retarget(dir: &Path, id: &str, branch: &str) {
    let branch = branch.trim_start_matches("refs/heads/");
    git(dir, &["config", "--add", "stw.durableBranches", branch]);
    let exists = git(dir, &["for-each-ref", &format!("refs/heads/{branch}")]);
    if exists.is_empty() {
        let shown = json(dir, &["show", id], 0);
        git(
            dir,
            &["branch", branch, &text(&shown["data"]["change"]["base"])],
        );
    }
    json(dir, &["rebase", id, "--onto", branch], 0);
}

/// `start` with `branch` as the target.
pub(crate) fn start_on(dir: &Path, branch: &str) -> (String, PathBuf) {
    let (id, ws) = start(dir);
    retarget(dir, &id, branch);
    (id, ws)
}

/// A commit in `ws`. In the worktree of a change it is made with `stw commit` (with its `Stw-Id` trailer): `save`,
/// `prepare` and `land` take a commit without one only after `save` has added it.
pub(crate) fn commit(ws: &Path, file: &str, content: &str, message: &str) -> String {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["add", "-A"]);
    let linked = fs::read_to_string(ws.join(".git")).is_ok_and(|t| t.contains("/worktrees/"));
    if linked {
        let doc = json(ws, &["commit", "-m", message], 0);
        assert_eq!(doc["outcome"], "done", "{doc}");
    } else {
        git(ws, &["commit", "-qm", message]);
    }
    git(ws, &["rev-parse", "HEAD"])
}

/// A commit made with `git commit` in any worktree: no trailer is added.
pub(crate) fn gcommit(ws: &Path, file: &str, content: &str, message: &str) -> String {
    fs::write(ws.join(file), content).unwrap();
    git(ws, &["add", "-A"]);
    git(ws, &["commit", "-qm", message]);
    git(ws, &["rev-parse", "HEAD"])
}

/// Commits the tracked edits in the worktree of a change with `stw commit`.
pub(crate) fn wcommit(ws: &Path, message: &str) {
    let doc = json(ws, &["commit", "-m", message], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
}

/// Replaces the commit at HEAD of the worktree of a change with `stw amend`.
pub(crate) fn wamend(ws: &Path, message: &str) {
    let doc = json(ws, &["amend", "-m", message], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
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

pub(crate) fn predecessors(fx: &Fx, id: &str) -> Vec<String> {
    let doc = record(fx, id);
    doc["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|fact| match fact["k"].as_str()? {
            "edge" if fact["kind"] != "commit" => fact["old"].as_str(),
            "kept" | "discarded" => fact["v"].as_str(),
            _ => None,
        })
        .map(str::to_owned)
        .collect()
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
fn start_creates_a_detached_worktree_and_no_branch() {
    let fx = fixture();
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let branches = git(&fx.path, &["for-each-ref", "refs/heads"]);
    let doc = json(&fx.path, &["start", "--name", "fix parser"], 0);
    assert_eq!(doc["schema_version"], 4);
    assert_eq!(doc["command"], "change start");
    assert_eq!(doc["outcome"], "done");
    assert_eq!(
        doc["writes"],
        serde_json::json!(["local-ref", "worktree", "file"])
    );
    assert!(doc["operation"].is_null() && doc["undo"].is_null());
    let id = text(&doc["change"]["id"]);
    assert_eq!(id.len(), 13, "{id}");
    assert!("GHJKMNPQRSTVWXYZ".contains(&id[..1]), "{id}");
    assert!(id
        .chars()
        .all(|c| "0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(c)));
    assert_eq!(doc["change"]["name"], "fix parser");
    assert_eq!(doc["change"]["status"], "open");
    assert_eq!(doc["change"]["base"], head.as_str());
    let ws = PathBuf::from(text(&doc["change"]["worktree"]));
    assert_eq!(
        ws,
        fx.path.canonicalize().unwrap().join(".worktrees").join(&id)
    );
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["worktree"]["state"], "ok",
        "{shown}"
    );
    assert_eq!(
        fx.path
            .join(text(&shown["data"]["change"]["worktree"]["path"]))
            .canonicalize()
            .unwrap(),
        ws.canonicalize().unwrap(),
        "{shown}"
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
    let plan = json(
        &fx.path,
        &["start", "--name", "work", "--base", "HEAD~1", "--dry-run"],
        0,
    );
    assert_eq!(plan["outcome"], "planned");
    assert_eq!(plan["writes"], serde_json::json!([]));
    assert_eq!(plan["base"], first.as_str());
    assert_eq!(state(&fx), before);
    let doc = json(
        &fx.path,
        &["start", "--name", "work", "--base", "HEAD~1"],
        0,
    );
    assert_eq!(doc["change"]["base"], first.as_str());
}

#[test]
fn a_refused_start_writes_nothing() {
    let fx = fixture();
    let before = state(&fx);
    for (args, exit, code) in [
        (
            vec!["start", "--name", "work", "--base", "nope"],
            2,
            "missing-rev",
        ),
        (vec!["start", "--name", "two\nlines"], 2, "bad-name"),
        (
            vec!["start", "--name", "work", "--dry-run", "--base", "nope"],
            2,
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
    let outside = crate::common::tempdir();
    let doc = json(outside.path(), &["start", "--name", "work"], 2);
    assert_eq!(doc["error"]["code"], "not-a-repository");
}

#[test]
fn start_refuses_a_missing_or_blank_name_and_writes_nothing() {
    let fx = fixture();
    let before = state(&fx);
    for name in [
        None,
        Some(""),
        Some("   "),
        Some("\t"),
        Some("\n"),
        Some("\u{200B}"),
        Some("\u{202E} \u{FEFF}"),
        Some("\u{200E}"),
        Some("\u{2066}\u{2069}"),
        Some("\u{AD}"),
        Some(" \t\n "),
    ] {
        for dry in [false, true] {
            let mut args = vec!["start"];
            if let Some(name) = name {
                args.extend(["--name", name]);
            }
            if dry {
                args.push("--dry-run");
            }
            let doc = json(&fx.path, &args, 2);
            assert_eq!(doc["outcome"], "refused", "{args:?}: {doc}");
            assert_eq!(doc["error"]["code"], "name-required", "{args:?}: {doc}");
            assert!(
                text(&doc["error"]["next"]).contains("--name"),
                "{args:?}: {doc}"
            );
            assert_eq!(doc["writes"], serde_json::json!([]));
        }
    }
    let doc = json(&fx.path, &["start", "--name", "a\u{7}b"], 2);
    assert_eq!(doc["error"]["code"], "bad-name", "{doc}");
    assert_eq!(state(&fx), before);
    assert_eq!(lock_files(&fx.path), Vec::<String>::new());
    let doc = json(&fx.path, &["start", "--name", "  fix it  "], 0);
    assert_eq!(doc["change"]["name"], "fix it", "{doc}");
}

#[test]
fn a_refused_start_next_command_can_be_executed_without_writing() {
    let fx = fixture();
    let before = state(&fx);
    // Substitute the documented placeholders and invoke the parsed argv directly.
    for args in [
        vec!["start", "--name", "work", "--base", "nope"],
        vec!["start"],
    ] {
        let doc = json(&fx.path, &args, 2);
        let next = text(&doc["error"]["next"]);
        let suffix = next
            .strip_prefix("stw change start --name \"<what the change does>\"")
            .unwrap_or_else(|| panic!("unexpected start suggestion: {next}"));
        let mut suggested = vec!["start", "--name", "checked suggestion"];
        match suffix {
            "" => (),
            " --base REV" => suggested.extend(["--base", "HEAD"]),
            other => panic!("unexpected suggestion suffix: {other}"),
        }
        suggested.push("--dry-run");
        let plan = json(&fx.path, &suggested, 0);
        assert_eq!(plan["outcome"], "planned", "{plan}");
    }
    assert_eq!(state(&fx), before);
}

#[test]
fn a_record_with_an_empty_name_is_still_read() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let mut meta = record(&fx, &id);
    for fact in meta["facts"].as_array_mut().unwrap() {
        if fact["k"] == "name" {
            fact["v"] = serde_json::json!("");
        }
    }
    let file = fx.path.join(".git/record.json");
    fs::write(&file, meta.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &blob],
    );
    let doc = json(&fx.path, &[], 0);
    assert_eq!(doc["data"]["items"][0]["title"], "", "{doc}");
    let doc = json(&fx.path, &["show", &id], 0);
    assert_eq!(doc["data"]["change"]["title"], "", "{doc}");
}

#[test]
fn a_start_that_git_refuses_leaves_no_folder_and_no_ref() {
    let fx = fixture();
    git_config(&fx, "[filter \"x\"]\n\tsmudge = cat\n");
    let refs = git(&fx.path, &["for-each-ref"]);
    let doc = json(&fx.path, &["start", "--name", "work"], 1);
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
    assert_eq!(doc["data"]["items"][0]["changes"][0]["kind"], "commit");
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["before"],
        base.as_str()
    );
    assert_eq!(doc["data"]["items"][0]["changes"][0]["after"], one.as_str());
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["first_commit"],
        one.as_str()
    );
    assert_eq!(doc["writes"], serde_json::json!(["local-ref", "file"]));
    assert_eq!(reference(&fx, &id, "head"), one);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["predecessors"],
        serde_json::json!([])
    );

    let again = json(&fx.path, &["save", &id], 0);
    assert_eq!(again["outcome"], "ok");
    assert_eq!(again["writes"], serde_json::json!([]));

    wamend(&ws, "one, reworded");
    let amended = git(&ws, &["rev-parse", "HEAD"]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "amend",
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["predecessors"],
        serde_json::json!([one])
    );
    assert_eq!(reference(&fx, &id, "pred/1"), one);
    assert_eq!(reference(&fx, &id, "head"), amended);

    let onto = commit(&fx.path, "moved", "m\n", "main moves");
    git(&ws, &["rebase", "-q", &onto]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "rebase",
        "{doc}"
    );
    assert_eq!(doc["data"]["items"][0]["changes"][0]["base"], onto.as_str());
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["predecessors"],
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
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["predecessors"],
        serde_json::json!([lost])
    );
    assert_eq!(reference(&fx, &id, "pred/0"), lost);

    let other = commit(&fx.path, "other", "o\n", "not made here");
    git(&ws, &["checkout", "-q", "--detach", &other]);
    let doc = json(&fx.path, &["save", &id], 0);
    assert_eq!(
        doc["data"]["items"][0]["changes"][0]["kind"], "move",
        "{doc}"
    );
    let rec = record(&fx, &id);
    assert_eq!(facts(&rec, "edge").last().unwrap()["origin"], "foreign");
}

#[test]
fn save_without_an_id_works_inside_the_worktree_only() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let one = commit(&ws, "one", "1\n", "one");
    let doc = json(&fx.path, &["save"], 2);
    assert_eq!(doc["error"]["code"], "usage");
    let doc = json(&ws, &["save"], 0);
    assert_eq!(doc["data"]["items"][0]["changes"][0]["change"], id.as_str());
    assert_eq!(reference(&fx, &id, "head"), one);
    // -C is `as if stw had been started there`
    let doc = json(&fx.path, &["save", "-C", ws.to_str().unwrap()], 0);
    assert_eq!(doc["outcome"], "ok");
}

#[test]
fn ids_are_read_tolerantly_and_refused_when_short_or_ambiguous() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let typed = id.to_lowercase().replace('1', "l").replace('0', "o");
    let doc = json(&fx.path, &["show", &typed[..6]], 0);
    assert_eq!(doc["data"]["change"]["id"], id.as_str());
    for bad in ["K7M", "chg-K7M3", "K7MU", "K7M39QW2X4TBU"] {
        let doc = json(&fx.path, &["show", bad], 2);
        assert_eq!(doc["error"]["code"], "bad-id", "{bad}");
    }
    let doc = json(&fx.path, &["show", "ZZZZZZZZZZZZ"], 2);
    assert_eq!(doc["error"]["code"], "not-found");
    assert_eq!(doc["error"]["next"][0]["command"], "stw change --all");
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
    let doc = json(&fx.path, &["show", &id[..4]], 2);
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
        let doc = json(&fx.path, args, 2);
        assert_eq!(doc["outcome"], "refused", "{doc}");
        assert_eq!(doc["error"]["code"], code, "{doc}");
        assert_eq!(state(&fx), before, "{code}");
    };
    refused(&["save", &id, "--expect-head", &one], "moved-since");

    git(&ws, &["switch", "-qc", "topic"]);
    refused(&["save", &id], "worktree-on-branch");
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
    refused(&["save", &id], "worktree-foreign");
    fs::remove_file(&marker).unwrap();
    refused(&["save", &id], "worktree-missing");
    fs::write(&marker, kept).unwrap();

    fs::rename(&ws, ws.with_extension("away")).unwrap();
    refused(&["save", &id], "worktree-missing");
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
    let doc = json(&fx.path, &["save", &id], 2);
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
    assert_eq!(doc["data"]["items"][0]["changes"][0]["kind"], "commit");
    assert_eq!(doc["data"]["items"][0]["changes"][0]["after"], one.as_str());
    assert_eq!(state(&fx), before);
}

#[test]
fn the_overview_and_list_read_and_name_findings() {
    let fx = fixture();
    let empty = json(&fx.path, &[], 0);
    assert_eq!(empty["outcome"], "listed");
    assert_eq!(empty["data"]["items"], serde_json::json!([]));
    // a suggested command must be one that stw accepts: it names the required --name
    assert_eq!(
        empty["next"][0]["command"],
        "stw change start --name \"<what the change does>\""
    );

    let (first, ws) = start(&fx.path);
    let (second, gone) = start(&fx.path);
    commit(&ws, "one", "1\n", "one");
    fs::rename(&gone, gone.with_extension("away")).unwrap();
    let before = state(&fx);
    for args in [&[][..], &["list"][..]] {
        let doc = json(&fx.path, args, 0);
        assert_eq!(doc["data"]["items"].as_array().unwrap().len(), 2, "{doc}");
        let codes: BTreeSet<_> = doc["notices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| (text(&f["changes"][0]), text(&f["code"])))
            .collect();
        assert_eq!(
            codes,
            BTreeSet::from([
                (first.clone(), "unsaved-commits".to_string()),
                (second.clone(), "worktree-missing".to_string()),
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
    // the worktree of a change sees the same repository
    assert_eq!(
        json(&ws, &[], 0)["data"]["items"].as_array().unwrap().len(),
        2
    );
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

#[test]
fn list_counts_unsaved_commits_and_files_separately() {
    let fx = fixture();
    let (clean, _) = start(&fx.path);
    let (dirty, dirty_ws) = start(&fx.path);
    let (ahead, ahead_ws) = start(&fx.path);
    let (both, both_ws) = start(&fx.path);
    let (missing, missing_ws) = start(&fx.path);
    let (moved, moved_ws) = start(&fx.path);
    fs::write(dirty_ws.join("untracked"), "file only").unwrap();
    commit(&ahead_ws, "committed", "1\n", "one");
    let saved = commit(&both_ws, "old", "one\n", "saved");
    json(&fx.path, &["save", &both], 0);
    commit(&both_ws, "one", "1\n", "one");
    let tip = commit(&both_ws, "two", "2\n", "two");
    git(&both_ws, &["mv", "old", "renamed"]);
    fs::write(both_ws.join("one"), "staged\n").unwrap();
    git(&both_ws, &["add", "one"]);
    fs::write(both_ws.join("one"), "unstaged too\n").unwrap();
    fs::write(both_ws.join("untracked"), "file\n").unwrap();
    fs::rename(&missing_ws, missing_ws.with_extension("away")).unwrap();
    let old = git(&moved_ws, &["rev-parse", "HEAD"]);
    commit(&moved_ws, "saved", "saved\n", "saved");
    json(&fx.path, &["save", &moved], 0);
    git(&moved_ws, &["checkout", "--detach", &old]);

    let before = state(&fx);
    let doc = json(&fx.path, &["list"], 0);
    let row = |id: &str| {
        doc["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
    };
    let shown = String::from_utf8(stw(&fx.path, &["list"]).stdout).unwrap();
    let line = |id: &str| {
        shown
            .lines()
            .find(|line| line.starts_with(row(id)["short_id"].as_str().unwrap()))
            .unwrap()
    };
    assert!(line(&dirty).contains("1 file  "), "{shown}");
    assert!(line(&ahead).contains("1 commit  "), "{shown}");
    assert!(line(&both).contains("2 commits, 3 files"), "{shown}");
    assert!(line(&clean).contains("  no  "), "{shown}");
    assert!(line(&missing).contains("unknown"), "{shown}");
    assert!(line(&moved).contains("head moved"), "{shown}");
    for (id, commits, files) in [
        (clean, 0, 0),
        (dirty.clone(), 0, 1),
        (ahead, 1, 0),
        (both.clone(), 2, 3),
        (moved.clone(), 0, 0),
    ] {
        assert_eq!(
            row(&id)["unsaved"]["commits"].as_u64().unwrap_or_default(),
            commits,
            "{doc}"
        );
        assert_eq!(
            row(&id)["worktree"]["files"]["value"]["count"],
            files,
            "{doc}"
        );
    }
    assert!(row(&dirty)["unsaved"]["head"].is_null(), "{doc}");
    assert_eq!(row(&both)["head"], saved, "{doc}");
    assert_eq!(row(&both)["unsaved"]["head"], tip, "{doc}");
    assert!(
        row(&missing)["worktree"]["files"]["value"]["count"].is_null(),
        "{doc}"
    );
    assert!(row(&missing)["unsaved"]["commits"].is_null(), "{doc}");
    assert_eq!(row(&moved)["unsaved"]["head"], old, "{doc}");
    assert_eq!(state(&fx), before);

    let fake = fx.path.join("fake-status");
    fs::create_dir(&fake).unwrap();
    let path = fake_git(
        &fake,
        "case \"$*\" in *'status --porcelain'*) exit 7;; esac",
    );
    let failed = json_with_path(&fx.path, &["list"], &path, 0);
    let row = failed["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == dirty)
        .unwrap();
    assert_eq!(
        row["unsaved"]["commits"].as_u64().unwrap_or_default(),
        0,
        "{failed}"
    );
    assert!(
        row["worktree"]["files"]["value"]["count"].is_null(),
        "{failed}"
    );
    let shown = String::from_utf8(run_with_path(&fx.path, &["list"], &path).stdout).unwrap();
    assert!(shown.contains("files unknown"), "{shown}");
    assert_eq!(state(&fx), before);
}

#[test]
fn list_counts_no_commit_of_a_fetched_main_that_is_ahead_of_the_local_one() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "own", "one\n", "own");
    json(&fx.path, &["save", &id], 0);
    let local = git(&fx.path, &["rev-parse", "main"]);
    for i in 0..3 {
        commit(&fx.path, "fetched", &format!("{i}\n"), "fetched");
    }
    git(
        &fx.path,
        &["update-ref", "refs/remotes/origin/main", "HEAD"],
    );
    git(&fx.path, &["reset", "--hard", &local]);
    git(&ws, &["rebase", "origin/main"]);
    let doc = json(&fx.path, &["list"], 0);
    assert_eq!(doc["data"]["items"][0]["unsaved"]["commits"], 1, "{doc}");
}

#[test]
fn list_counts_unsaved_commits_after_target_advances() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "own", "one\n", "own");
    json(&fx.path, &["save", &id], 0);
    for i in 0..20 {
        commit(&fx.path, "main-work", &format!("{i}\n"), "main work");
    }
    let main = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&ws, &["rebase", &main]);
    let before = state(&fx);
    let doc = json(&fx.path, &["list"], 0);
    let row = &doc["data"]["items"][0];
    assert_eq!(row["id"], id);
    assert_eq!(row["unsaved"]["commits"], 1, "{doc}");
    let shown = String::from_utf8(stw(&fx.path, &["list"]).stdout).unwrap();
    assert!(shown.contains("1 commit  "), "{shown}");
    assert_eq!(state(&fx), before);
}

#[test]
fn list_keeps_head_movement_with_dirty_files() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let base = git(&ws, &["rev-parse", "HEAD"]);
    commit(&ws, "own", "one\n", "own");
    json(&fx.path, &["save", &id], 0);
    git(&ws, &["checkout", "--detach", &base]);
    fs::write(ws.join("untracked"), "dirty\n").unwrap();
    let before = state(&fx);
    let doc = json(&fx.path, &["list"], 0);
    let row = &doc["data"]["items"][0];
    assert_eq!(row["unsaved"]["head"], base);
    assert_eq!(row["unsaved"]["commits"].as_u64().unwrap_or_default(), 0);
    assert_eq!(row["worktree"]["files"]["value"]["count"], 1);
    let shown = String::from_utf8(stw(&fx.path, &["list"]).stdout).unwrap();
    assert!(shown.contains("head moved, 1 file"), "{shown}");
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
    assert_eq!(doc["data"]["items"].as_array().unwrap().len(), 1, "{doc}");
    assert_eq!(doc["data"]["items"][0]["published"]["branch"], "docs/cli");
    let doc = json(&fx.path, &["--all"], 0);
    assert_eq!(doc["data"]["items"][1]["status"], "abandoned", "{doc}");
    let doc = json(&fx.path, &["show", "p2wq"], 0);
    assert_eq!(doc["data"]["change"]["title"], "from the spike");
    let doc = json(&fx.path, &["save", closed], 2);
    assert_eq!(doc["error"]["code"], "change-closed", "{doc}");
}

#[test]
fn parallel_starts_get_their_own_worktrees() {
    let fx = fixture();
    let started: Vec<(String, PathBuf)> = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..8).map(|_| scope.spawn(|| start(&fx.path))).collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    let ids: BTreeSet<_> = started.iter().map(|s| s.0.clone()).collect();
    assert_eq!(ids.len(), 8);
    let doc = json(&fx.path, &[], 0);
    assert_eq!(doc["data"]["items"].as_array().unwrap().len(), 8);
    assert_eq!(doc["notices"], serde_json::json!([]), "{doc}");
    let exclude = fs::read_to_string(fx.path.join(".git/info/exclude")).unwrap_or_default();
    assert!(exclude.lines().any(|l| l == ".worktrees/"), "{exclude}");
}

#[test]
fn a_submodule_repository_gets_its_worktree_inside_itself() {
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
    assert_eq!(json(&ws, &[], 0)["data"]["items"][0]["id"], id.as_str());
}

/// A record written before the rename names the checkout `workspace`; it is data, read as before and written as `worktree`.
fn legacy_record(common: &Path, id: &str) {
    let path = common.join("stw/changes").join(format!("{id}.json"));
    let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let ws = doc.as_object_mut().unwrap().remove("worktree").unwrap();
    doc["workspace"] = ws;
    fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
}

fn submodule_with_change(relative: &str) -> (Fx, Fx, PathBuf, String, PathBuf, PathBuf) {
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
            relative,
        ],
    );
    let sub = outer.path.join(relative).canonicalize().unwrap();
    // a clone has no identity of its own, and `stw commit` runs `git commit` without the identity `git()` sets
    git(&sub, &["config", "user.name", "T"]);
    git(&sub, &["config", "user.email", "t@example.com"]);
    let (id, ws) = start(&sub);
    let common = PathBuf::from(git(&sub, &["rev-parse", "--git-common-dir"]).trim());
    let common = if common.is_absolute() {
        common
    } else {
        sub.join(common)
    };
    (inner, outer, sub, id, ws, common.canonicalize().unwrap())
}

#[test]
fn a_record_from_before_the_rename_still_finds_its_worktree_in_a_submodule() {
    for command in ["show", "save", "abandon"] {
        let (_inner, _outer, _sub, id, ws, common) = submodule_with_change("sub");
        legacy_record(&common, &id);
        // from inside the worktree: the fallback `.worktrees/<id>` must be found below the work tree of the submodule
        let exit = if command == "abandon" { 2 } else { 0 };
        let doc = json(&ws, &[command, &id], exit);
        if command == "abandon" {
            assert_eq!(doc["error"]["code"], "caller-in-worktree", "{doc}");
            assert!(ws.is_dir());
        } else {
            let state = if command == "show" {
                &doc["data"]["change"]["worktree"]["state"]
            } else {
                &doc["data"]["items"][0]["changes"][0]["worktree_state"]
            };
            assert_eq!(state, "ok", "{command}: {doc}");
        }
    }
}

#[test]
fn a_closed_record_from_before_the_rename_reopens_and_an_open_one_lands_in_a_submodule() {
    let (_inner, _outer, sub, id, ws, common) = submodule_with_change("sub");
    json(&sub, &["abandon", &id], 0);
    assert!(!ws.exists());
    legacy_record(&common, &id);
    let doc = json(&sub, &["reopen", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert!(ws.is_dir());
    commit(&ws, "y.txt", "y\n", "Work");
    json(&ws, &["save", &id], 0);
    legacy_record(&common, &id);
    let doc = json(&sub, &["land", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    assert!(ws.is_dir());
}

#[test]
fn a_record_without_a_path_finds_its_worktree_below_the_work_tree_of_a_submodule() {
    for relative in ["sub", "projects/sub"] {
        let (_inner, _outer, sub, id, ws, common) = submodule_with_change(relative);
        assert!(
            common.ends_with(Path::new(".git/modules").join(relative)),
            "{common:?}"
        );
        let path = common.join("stw/changes").join(format!("{id}.json"));
        let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        doc.as_object_mut().unwrap().remove("worktree");
        fs::write(&path, serde_json::to_vec(&doc).unwrap()).unwrap();
        // core.worktree names the actual submodule checkout at either nesting depth.
        let shown = json(&ws, &["show", &id], 0);
        assert_eq!(
            shown["data"]["change"]["worktree"]["state"], "ok",
            "{relative}: {shown}"
        );
        assert_eq!(
            shown["data"]["change"]["worktree"]["path"],
            ws.strip_prefix(&sub).unwrap().to_str().unwrap(),
            "{relative}: {shown}"
        );
    }
}

#[test]
fn a_legacy_workspace_key_is_read_and_a_save_writes_worktree() {
    let (_inner, _outer, sub, id, ws, common) = submodule_with_change("sub");
    legacy_record(&common, &id);
    commit(&ws, "x.txt", "x\n", "More work");
    let doc = json(&sub, &["save", &id], 0);
    assert_eq!(doc["outcome"], "done", "{doc}");
    let file: Value = serde_json::from_slice(
        &fs::read(common.join("stw/changes").join(format!("{id}.json"))).unwrap(),
    )
    .unwrap();
    assert_eq!(file["worktree"], ws.to_str().unwrap(), "{file}");
    assert!(file.get("workspace").is_none(), "{file}");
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
fn broken_records_and_orphaned_worktrees_are_findings_not_failures() {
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
    assert_eq!(doc["data"]["items"], serde_json::json!([]), "{doc}");
    let codes: BTreeSet<_> = doc["notices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| (text(&f["changes"][0]), text(&f["code"])))
        .collect();
    assert_eq!(
        codes,
        BTreeSet::from([
            (id, "worktree-without-change".to_string()),
            (other.clone(), "unreadable-record".to_string()),
        ])
    );
    let doc = json(&fx.path, &["show", &other], 1);
    assert_eq!(doc["error"]["code"], "unreadable-record");
}

#[test]
fn tidy_apply_leaves_the_worktree_of_a_change() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    let manifests = crate::common::tempdir();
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
    assert_eq!(json(&fx.path, &[], 0)["notices"], serde_json::json!([]));
}

#[test]
fn a_refused_start_leaves_nothing_and_no_start_leaves_a_lock_file() {
    let fx = fixture();
    let bin = crate::common::tempdir();
    let path = fake_git(
        bin.path(),
        r#"case "$*" in *"worktree add"*) echo no >&2; exit 1;; esac"#,
    );
    let doc = json_with_path(&fx.path, &["start", "--name", "work"], &path, 1);
    assert_eq!(doc["error"]["code"], "git-failed", "{doc}");
    assert!(!fx.path.join(".worktrees").exists());
    assert_eq!(lock_files(&fx.path), Vec::<String>::new());
    assert_eq!(json(&fx.path, &[], 0)["notices"], serde_json::json!([]));

    let (id, ws) = start(&fx.path);
    commit(&ws, "b", "b\n", "b");
    json(&ws, &["save"], 0);
    assert_eq!(lock_files(&fx.path), Vec::<String>::new(), "{id}");
}

#[test]
fn only_one_worktree_add_runs_at_a_time() {
    let fx = fixture();
    let bin = crate::common::tempdir();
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
            .map(|_| {
                scope.spawn(|| json_with_path(&fx.path, &["start", "--name", "work"], &path, 0))
            })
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

fn label(dir: &Path, id: &str, action: &[&str], agent: &str, exit: i32) -> Value {
    let mut args = vec!["label", id];
    args.extend_from_slice(action);
    args.extend_from_slice(&["--agent", agent]);
    json(dir, &args, exit)
}

#[test]
fn label_json_always_has_labels() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    assert_eq!(
        json(&fx.path, &["show", &id], 0)["data"]["change"]["labels"],
        serde_json::json!([])
    );
    assert_eq!(
        json(&fx.path, &["list"], 0)["data"]["items"][0]["labels"],
        serde_json::json!([])
    );
}

#[test]
fn label_add_rm_list_roundtrip() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let raw = reference(&fx, &id, "meta");
    let planned = label(&fx.path, &id, &["add", "spike", "--dry-run"], "human", 0);
    assert_eq!(planned["outcome"], "planned");
    assert_eq!(planned["writes"], serde_json::json!([]));
    assert_eq!(reference(&fx, &id, "meta"), raw);
    assert_eq!(
        label(&fx.path, &id, &["add", "spike"], "human", 0)["writes"],
        serde_json::json!(["local-ref"])
    );
    label(&fx.path, &id, &["add", "performance"], "human", 0);
    assert_eq!(
        label(&fx.path, &id, &[], "sol-1", 0)["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(["performance", "spike"])
    );
    label(&fx.path, &id, &["rm", "spike"], "human", 0);
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["labels"],
        serde_json::json!(["performance"])
    );
    let label_history: Vec<_> = shown["data"]["change"]["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|fact| fact["kind"] == "labels")
        .map(|fact| fact["value"].clone())
        .collect();
    assert_eq!(
        label_history,
        [
            serde_json::json!({"action":"add", "label":"spike"}),
            serde_json::json!({"action":"add", "label":"performance"}),
            serde_json::json!({"action":"rm", "label":"spike"}),
        ]
    );
}

fn check_owner_label_on_close(action: &str) {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, "work", "work\n", "Work");
    json(&fx.path, &["save", &id], 0);
    label(&fx.path, &id, &["add", "needs-owner-now"], "human", 0);
    label(&fx.path, &id, &["add", "needs-owner"], "sol-1", 0);
    if action == "reconcile" {
        git(&fx.path, &["merge", "--ff-only", &head]);
    }
    let before = record(&fx, &id);
    json(&fx.path, &[action, &id, "--dry-run"], 0);
    assert_eq!(record(&fx, &id), before);
    let added = before["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["k"] == "label" && f["v"] == "needs-owner")
        .unwrap();
    assert_eq!(added["op"], "add");
    assert_eq!(added["by"], "sol-1");

    json(&fx.path, &[action, &id], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    let change = &shown["data"]["change"];
    assert_eq!(change["labels"], serde_json::json!(["needs-owner-now"]));
    let events: Vec<_> = change["history"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["kind"] == "labels" && f["value"]["label"] == "needs-owner")
        .map(|f| f["value"]["action"].as_str().unwrap())
        .collect();
    assert_eq!(events, ["add", "rm"]);
    let meta = git(
        &fx.path,
        &["cat-file", "blob", &format!("refs/stw/recovery/{id}/meta")],
    );
    let stored: Value = serde_json::from_str(&meta).unwrap();
    let facts = stored["facts"].as_array().unwrap();
    assert!(facts.contains(added));
    let removed = facts
        .iter()
        .find(|f| f["k"] == "label" && f["v"] == "needs-owner" && f["op"] == "rm")
        .unwrap();
    assert_eq!(removed["by"], "stw");
    if action == "abandon" {
        json(&fx.path, &["reopen", &id], 0);
        assert_eq!(
            json(&fx.path, &["show", &id], 0)["data"]["change"]["labels"],
            serde_json::json!(["needs-owner-now"])
        );
    }
}

#[test]
fn label_needs_owner_ends_on_land() {
    check_owner_label_on_close("land");
}

#[test]
fn label_needs_owner_ends_on_reconcile() {
    check_owner_label_on_close("reconcile");
}

#[test]
fn label_needs_owner_ends_on_abandon() {
    check_owner_label_on_close("abandon");
}

#[test]
fn label_rejects_bad_text() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let before = reference(&fx, &id, "meta");
    let long = "a".repeat(25);
    for value in [
        "",
        "UPPER",
        &long,
        " ",
        "x y",
        "a_b",
        "a.b",
        "a/b",
        "a:b",
        "😀",
        "ä",
        "x\u{202e}",
        "x\u{200b}",
        "x\n",
        "x\u{7f}",
        "x--y",
        "x-",
    ] {
        assert_eq!(
            label(&fx.path, &id, &["add", value], "human", 2)["error"]["code"],
            "bad-label",
            "{value:?}"
        );
        assert_eq!(reference(&fx, &id, "meta"), before);
    }
    for value in ["needs-rebase", "conflict", "waiting-owner", "waiting-codex"] {
        assert_eq!(
            label(&fx.path, &id, &["add", value], "human", 2)["error"]["code"],
            "reserved-label"
        );
    }
    label(&fx.path, &id, &["add", "x"], "human", 0);
    label(&fx.path, &id, &["add", &"a".repeat(24)], "human", 0);
}

#[test]
fn label_add_is_idempotent_and_ninth_is_refused() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    label(&fx.path, &id, &["add", "a"], "human", 0);
    let one = reference(&fx, &id, "meta");
    assert_eq!(
        label(&fx.path, &id, &["add", "a"], "human", 0)["outcome"],
        "ok"
    );
    assert_eq!(reference(&fx, &id, "meta"), one);
    assert_eq!(
        label(&fx.path, &id, &["rm", "absent"], "human", 0)["outcome"],
        "ok"
    );
    assert_eq!(reference(&fx, &id, "meta"), one);
    for value in ["b", "c", "d", "e", "f", "g", "h"] {
        label(&fx.path, &id, &["add", value], "human", 0);
    }
    let full = reference(&fx, &id, "meta");
    assert_eq!(
        label(&fx.path, &id, &["add", "i"], "human", 2)["error"]["code"],
        "too-many-labels"
    );
    assert_eq!(reference(&fx, &id, "meta"), full);
    label(&fx.path, &id, &["rm", "h"], "human", 0);
}

#[test]
fn label_churn_is_bounded() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    label(&fx.path, &id, &["add", "keep"], "human", 0);
    let original = record(&fx, &id)["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["k"] == "label")
        .unwrap()
        .clone();
    for _ in 0..100 {
        label(&fx.path, &id, &["add", "x"], "human", 0);
        label(&fx.path, &id, &["rm", "x"], "human", 0);
    }
    let stored = record(&fx, &id);
    let label_facts: Vec<_> = stored["facts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["k"] == "label")
        .collect();
    assert!(label_facts.len() <= 64);
    assert!(label_facts.contains(&&original));
    assert_eq!(
        label(&fx.path, &id, &["list"], "human", 0)["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(["keep"])
    );
}

fn label_write_fixture_record(fx: &Fx, id: &str, value: &Value) -> String {
    let path = fx.path.parent().unwrap().join("label-fixture.json");
    fs::write(&path, serde_json::to_vec(value).unwrap()).unwrap();
    let oid = git(&fx.path, &["hash-object", "-w", path.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/changes/{id}/meta"), &oid],
    );
    oid
}

#[test]
fn label_state_is_derived_in_array_order() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let mut meta = record(&fx, &id);
    meta["facts"].as_array_mut().unwrap().extend([
        serde_json::json!({"k":"label","v":"a","op":"add","at":3,"by":"human"}),
        serde_json::json!({"k":"label","v":"a","op":"rm","at":2,"by":"human"}),
        serde_json::json!({"k":"label","v":"b","op":"add","at":1,"by":"human"}),
        serde_json::json!({"k":"label","v":"bad\n","op":"add","at":0,"by":"human"}),
        serde_json::json!({"k":"label","v":"b","op":"toggle","at":0,"by":"human"}),
        serde_json::json!({"k":"label","v":"c","op":"add"}),
        serde_json::json!({"k":"label","v":"d","op":"add","at":0,"by":"invalid agent"}),
    ]);
    label_write_fixture_record(&fx, &id, &meta);
    let listed = label(&fx.path, &id, &["list"], "sol-1", 0);
    assert_eq!(
        listed["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(["b"])
    );
    assert_eq!(
        listed["notices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| (&n["code"], &n["count"]))
            .collect::<Vec<_>>(),
        vec![(&serde_json::json!("bad-label-fact"), &serde_json::json!(4))]
    );
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["labels"], serde_json::json!(["b"]));
    assert!(!shown["data"]["change"]["history"]
        .to_string()
        .contains("toggle"));
}

#[test]
fn label_only_needs_owner_can_be_changed_by_a_non_owner() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let claimed = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["claim", &id, "--as", "terra-1", "--json"])
        .output()
        .unwrap();
    assert!(claimed.status.success(), "{claimed:?}");
    label(&fx.path, &id, &["add", "needs-owner-now"], "terra-1", 0);
    let before = reference(&fx, &id, "meta");
    for action in [["add", "needs-owner2"], ["rm", "needs-owner-now"]] {
        assert_eq!(
            label(&fx.path, &id, &action, "sol-1", 2)["error"]["code"],
            "not-allowed"
        );
        assert_eq!(reference(&fx, &id, "meta"), before);
    }
    label(&fx.path, &id, &["add", "needs-owner"], "sol-1", 0);
    assert_eq!(
        label(&fx.path, &id, &["list"], "human", 0)["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(["needs-owner", "needs-owner-now"])
    );
    label(&fx.path, &id, &["rm", "needs-owner"], "other", 0);
    assert_eq!(
        label(&fx.path, &id, &["list"], "human", 0)["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(["needs-owner-now"])
    );
}

#[test]
fn label_write_needs_owner_or_human() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let claimed = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["claim", &id, "--as", "terra-1", "--json"])
        .output()
        .unwrap();
    assert!(claimed.status.success(), "{claimed:?}");
    let before = reference(&fx, &id, "meta");
    for agent in ["sol-1", "opus-rev-1", "other", "unknown"] {
        assert_eq!(
            label(&fx.path, &id, &["add", "spike"], agent, 2)["error"]["code"],
            "not-allowed"
        );
        assert_eq!(reference(&fx, &id, "meta"), before);
    }
    label(&fx.path, &id, &["add", "spike"], "terra-1", 0);
    label(&fx.path, &id, &["rm", "spike"], "human", 0);
    assert_eq!(
        label(&fx.path, &id, &["list"], "sol-1", 0)["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!([])
    );
}

#[test]
fn list_label_filter_and_closed_changes() {
    let fx = fixture();
    let (a, _) = start(&fx.path);
    let (b, _) = start(&fx.path);
    let (bad, _) = start(&fx.path);
    label(&fx.path, &a, &["add", "spike"], "human", 0);
    label(&fx.path, &a, &["add", "performance"], "human", 0);
    label(&fx.path, &b, &["add", "spike"], "human", 0);
    label_write_fixture_record(&fx, &bad, &serde_json::json!({"bad":true}));
    let filtered = json(
        &fx.path,
        &["list", "--label", "spike", "--label", "performance"],
        0,
    );
    assert_eq!(filtered["data"]["items"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["data"]["items"][0]["id"], a);
    assert!(filtered["notices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["changes"][0] == bad && f["code"] == "unreadable-record"));
    assert_eq!(
        json(&fx.path, &["list", "--label", "missing"], 0)["data"]["items"],
        serde_json::json!([])
    );
    assert_eq!(
        json(&fx.path, &["list", "--label", "UPPER"], 2)["error"]["code"],
        "bad-label"
    );
    json(&fx.path, &["abandon", &a], 0);
    assert_eq!(
        label(&fx.path, &a, &["add", "new"], "human", 2)["error"]["code"],
        "change-closed"
    );
    assert_eq!(
        label(&fx.path, &a, &["list"], "sol-1", 0)["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(["performance", "spike"])
    );
    assert_eq!(
        json(&fx.path, &["list", "--all", "--label", "performance"], 0)["data"]["items"][0]["id"],
        a
    );
    json(&fx.path, &["reopen", &a], 0);
    assert_eq!(
        label(&fx.path, &a, &["list"], "human", 0)["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(["performance", "spike"])
    );
}

#[test]
fn label_write_is_compare_and_swap() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let values = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let successes = std::thread::scope(|scope| {
        let jobs: Vec<_> = values
            .iter()
            .map(|value| {
                let dir = &fx.path;
                let id = &id;
                scope.spawn(move || {
                    let output = stw(
                        dir,
                        &["label", id, "add", value, "--agent", "human", "--json"],
                    );
                    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
                    if output.status.success() {
                        Some(*value)
                    } else {
                        assert!(
                            matches!(
                                doc["error"]["code"].as_str(),
                                Some("change-busy" | "moved-since")
                            ),
                            "{doc}"
                        );
                        None
                    }
                })
            })
            .collect();
        jobs.into_iter()
            .filter_map(|job| job.join().unwrap())
            .collect::<BTreeSet<_>>()
    });
    assert!(!successes.is_empty());
    let actual = label(&fx.path, &id, &["list"], "human", 0);
    assert_eq!(
        actual["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(successes)
    );
}

#[test]
fn label_unknown_and_unreadable_change() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    assert_eq!(
        label(&fx.path, "ZZZZZZZZZZZZ", &["list"], "human", 2)["error"]["code"],
        "not-found"
    );
    assert_eq!(
        label(&fx.path, "x", &["list"], "human", 2)["error"]["code"],
        "bad-id"
    );
    let bad = label_write_fixture_record(&fx, &id, &serde_json::json!({"schema":0, "id":id}));
    for action in [&["list"][..], &["add", "spike"][..], &["rm", "spike"][..]] {
        let doc = label(&fx.path, &id, action, "human", 1);
        assert_eq!(doc["error"]["code"], "unreadable-record");
        assert_eq!(doc["writes"], serde_json::json!([]));
        assert_eq!(reference(&fx, &id, "meta"), bad);
    }
}

fn label_review(repo: &Path, agent: &str, args: &[&str], exit: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .arg("review")
        .args(args)
        .args(["--as", agent, "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn label_request_owner_and_review_are_unchanged() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    fs::write(ws.join("work"), "work\n").unwrap();
    git(&ws, &["add", "-N", "work"]);
    json(&ws, &["commit", "-m", "Work"], 0);
    json(&ws, &["save", &id], 0);
    label_review(&fx.path, "terra-1", &["start", &id], 0);
    let before_status =
        label_review(&fx.path, "sol-1", &["status", &id], 0)["data"]["items"][0]["review"].clone();
    let before_check = label_review(&fx.path, "sol-1", &["check", &id], 2);
    let before_land = json(&fx.path, &["land", &id, "--dry-run"], 0);
    let metadata = format!("refs/stw/changes/{id}/meta");
    let other_refs = |repo: &Path| {
        git(repo, &["for-each-ref", "--format=%(refname) %(objectname)"])
            .lines()
            .filter(|line| !line.starts_with(&metadata))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let before_refs = other_refs(&fx.path);
    assert_eq!(
        label(&fx.path, &id, &["add", "spike"], "sol-1", 2)["error"]["code"],
        "not-allowed"
    );
    label(&fx.path, &id, &["add", "spike"], "terra-1", 0);
    assert_eq!(
        label_review(&fx.path, "sol-1", &["status", &id], 0)["data"]["items"][0]["review"].clone(),
        before_status
    );
    assert_eq!(
        label_review(&fx.path, "sol-1", &["check", &id], 2),
        before_check
    );
    assert_eq!(json(&fx.path, &["land", &id, "--dry-run"], 0), before_land);
    assert_eq!(other_refs(&fx.path), before_refs);
    json(&fx.path, &["land", &id], 0);
    assert_eq!(
        label(&fx.path, &id, &["list"], "sol-1", 0)["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(["spike"])
    );
}

#[test]
fn label_meta_lease_refuses_an_external_write() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let pause = fx.path.parent().unwrap().join("label-pause");
    let reached = pause.with_extension("reached");
    let mut child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "change", "label", &id, "add", "spike", "--agent", "human", "--json",
        ])
        .env("STW_UNDO_PAUSE_AT", "before-label-ref")
        .env("STW_UNDO_PAUSE_FILE", &pause)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..300 {
        if reached.exists() {
            break;
        }
        if child.try_wait().unwrap().is_some() {
            panic!("label command exited before its exact CAS pause");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    if !reached.exists() {
        fs::write(&pause, "").unwrap();
        let _ = child.wait();
        panic!("label CAS pause not reached");
    }
    let mut outside = record(&fx, &id);
    outside["facts"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"k":"label", "v":"outside", "op":"add", "at":1, "by":"human"}));
    let old = label_write_fixture_record(&fx, &id, &outside);
    fs::write(&pause, "").unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "moved-since");
    assert_eq!(reference(&fx, &id, "meta"), old);
    assert_eq!(
        label(&fx.path, &id, &[], "human", 0)["data"]["items"][0]["changes"][0]["labels"],
        serde_json::json!(["outside"])
    );
}

/// Execute the entire printed recovery line with the CLI built for these tests.
pub(crate) fn recover_from_line(dir: &Path, line: &str) -> PathBuf {
    assert!(dir.is_absolute());
    let out = Command::new("sh")
        .current_dir(dir)
        .env("STW_BIN", env!("CARGO_BIN_EXE_stw"))
        .args(["-c", &format!("stw() {{ \"$STW_BIN\" \"$@\"; }}\n{line}")])
        .output()
        .unwrap();
    assert!(out.status.success(), "{line}: {out:?}");
    let printed = String::from_utf8(out.stdout).unwrap();
    PathBuf::from(
        printed
            .lines()
            .find_map(|s| s.strip_prefix("worktree   "))
            .unwrap_or_else(|| panic!("{printed}")),
    )
}

#[test]
fn one_broken_conflict_record_has_one_finding_for_all_open_changes() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    for _ in 0..3 {
        start(&fx.path);
    }
    let tip = git(&fx.path, &["rev-parse", "HEAD"]);
    git(
        &fx.path,
        &["update-ref", &format!("refs/stw/data/conflicts/{id}"), &tip],
    );
    let output = stw(&fx.path, &[]);
    let lines = String::from_utf8(output.stdout).unwrap();
    let findings = lines.split_once("\nfindings\n").unwrap().1;
    assert_eq!(
        findings.matches("refs/stw/data/conflicts/").count(),
        1,
        "{lines}"
    );
    let doc = json(&fx.path, &[], 0);
    assert_eq!(
        doc["notices"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["code"] == "invalid-conflict-record")
            .count(),
        1,
        "{doc}"
    );
    assert_eq!(
        doc["data"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["conflicts"]["state"] == "unknown")
            .count(),
        4
    );
}

#[test]
fn a_change_keeps_its_named_target_even_at_the_same_commit() {
    let fx = fixture();
    git(&fx.path, &["branch", "release/1"]);
    let doc = json(
        &fx.path,
        &["start", "--name", "one", "--base", "release/1"],
        0,
    );
    let id = doc["change"]["id"].as_str().unwrap();
    assert_eq!(doc["change"]["target"], "refs/heads/release/1", "{doc}");
    git(&fx.path, &["branch", "-m", "release/1", "release/2"]);
    let shown = json(&fx.path, &["show", id], 0);
    assert_eq!(
        shown["data"]["change"]["target"]["ref"],
        "refs/heads/release/1"
    );
    let ws = PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
    commit(&ws, "work", "1\n", "work");
    json(&fx.path, &["save", id], 0);
    let refused = json(&fx.path, &["land", id, "--dry-run"], 2);
    assert_eq!(refused["error"]["code"], "target-missing");
    json(&fx.path, &["rebase", id, "--onto", "release/2"], 0);
    let shown = json(&fx.path, &["show", id], 0);
    assert_eq!(
        shown["data"]["change"]["target"]["ref"],
        "refs/heads/release/2"
    );
    let other = json(&fx.path, &["land", id, "--into", "main", "--dry-run"], 2);
    assert_eq!(other["error"]["code"], "target-differs");
}

#[test]
fn a_temporary_checkout_starts_at_the_default_tip() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "main"]);
    git(&fx.path, &["checkout", "-qb", "temporary"]);
    commit(&fx.path, "local", "1\n", "local");
    let (id, _) = start(&fx.path);
    assert_eq!(reference(&fx, &id, "head"), base);
    let refused = json(&fx.path, &["rebase", &id, "--onto", "temporary"], 2);
    assert_eq!(refused["error"]["code"], "target-not-durable");
}

#[test]
fn a_new_target_needs_a_new_clear_without_a_new_commit() {
    let fx = fixture();
    git(&fx.path, &["branch", "release/1"]);
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, "work", "1\n", "work");
    json(&fx.path, &["save", &id], 0);
    let reason = fx.path.join("reason");
    fs::write(&reason, "Reviewed the change.").unwrap();
    let review = |agent: &str, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_AGENT", agent)
            .arg("review")
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    };
    let clear = || {
        review(
            "sol-1",
            &[
                "post",
                "--head",
                &head,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason.to_str().unwrap(),
            ],
        );
    };
    review("terra-1", &["start", &id]);
    clear();
    let verdict = || {
        json(&fx.path, &["show", &id], 0);
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args(["review", "status", &id, "--json"])
            .output()
            .unwrap();
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        doc["data"]["items"][0]["patch_sets"][0]["verdict"].clone()
    };
    assert_eq!(verdict(), "clear");
    json(&fx.path, &["rebase", &id, "--onto", "release/1"], 0);
    assert_eq!(reference(&fx, &id, "head"), head);
    assert_ne!(verdict(), "clear");
    clear();
    assert_eq!(verdict(), "clear");
}

#[test]
fn an_assumed_target_stays_assumed_until_it_is_chosen() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    // a record of an earlier version has no target fact
    let meta = format!("refs/stw/changes/{id}/meta");
    let mut doc: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta])).unwrap();
    doc["facts"]
        .as_array_mut()
        .unwrap()
        .retain(|fact| fact["k"] != "target");
    let file = fx.path.join(".git/old-record");
    fs::write(&file, doc.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &meta, &blob]);
    let assumed =
        || json(&fx.path, &["show", &id], 0)["data"]["change"]["target"]["assumed"].clone();
    assert_eq!(assumed(), true);
    commit(&ws, "work", "1\n", "work");
    json(&fx.path, &["save", &id], 0);
    assert_eq!(assumed(), true);
    json(&fx.path, &["rebase", &id, "--onto", "main"], 0);
    assert_eq!(assumed(), false);
}

pub(super) fn validate_document(doc: &Value) {
    let name = doc["command"].as_str().unwrap().replace(' ', "-");
    let file = format!("schema/cli/5/{name}.json");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(&file);
    let schema: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let check = jsonschema::validator_for(&schema).unwrap();
    if let Err(error) = check.validate(doc) {
        panic!("{error} at {}: {doc}", error.instance_path());
    }
    let mut invalid = doc.clone();
    invalid["schema_version"] = serde_json::json!(4);
    assert!(!check.is_valid(&invalid), "{file}");
}

#[test]
fn shared_change_projection_on_an_open_stack() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "menu", "oat", "Offer oat milk");
    json(&ws, &["save", &id], 0);
    let shown = json(&fx.path, &["show", &id], 0);
    assert_eq!(shown["schema_version"], 5);
    let change = &shown["data"]["change"];
    assert_eq!(change["id"], id);
    assert_eq!(change["phase"], "not-requested");
    assert_eq!(change["patch_sets"][0]["id"], change["current"]);
    let list = json(&fx.path, &["list"], 0);
    let mut item = change.clone();
    for field in ["patch_sets", "history", "orphaned"] {
        item.as_object_mut().unwrap().remove(field).unwrap();
    }
    assert_eq!(list["data"]["items"][0], item);
    let path = json(&fx.path, &["path", &id], 0);
    assert_eq!(path["data"]["change"], *change);
    let run = |args: &[&str]| -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args(["review"])
            .args(args)
            .args(["--as", "author-1", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let status = run(&["status", &id]);
    let inbox = run(&["inbox"]);
    for report in [&shown, &list, &path, &status, &inbox] {
        validate_document(report);
    }
    assert_eq!(status["data"]["items"][0], *change);
}

#[test]
fn preview_and_landing_share_the_chain_entry() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let head = commit(&ws, "menu", "oat", "Offer oat milk");
    json(&ws, &["save", &id], 0);
    for dry_run in [true, false] {
        let mut args = vec!["land", &id];
        if dry_run {
            args.push("--dry-run")
        }
        let report = json(&fx.path, &args, 0);
        assert_eq!(report["schema_version"], 5);
        validate_document(&report);
        let write = &report["data"]["items"][0];
        assert_eq!(write["dry_run"], dry_run);
        let step = &write["changes"][0];
        assert_eq!(step["change"], id);
        assert_eq!(step["before"], base);
        assert_eq!(step["after"], head);
        assert_eq!(step["patch_set"], format!("{id}/1"));
        assert_eq!(step["landing"]["target"], "refs/heads/main");
        assert_eq!(step["commits"][0]["hash"], head);
    }
}

#[test]
fn worktree_commit_syncs_the_index_and_leaves_other_files_alone() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    fs::write(ws.join("new"), "new\n").unwrap();
    fs::write(ws.join("a"), "changed\n").unwrap();
    let admin = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"]));
    let before = fs::read(admin.join("index")).unwrap();
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let refused = stw(&ws, &["commit", "-m", "tracked"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let reason = String::from_utf8_lossy(&refused.stderr);
    for hint in ["new", "stw add", "--tracked", "-- new"] {
        assert!(reason.contains(hint), "{reason}");
    }
    assert_eq!(fs::read(admin.join("index")).unwrap(), before);
    assert!(!admin.join("index.lock").exists());
    assert!(!admin.join("stw-commit-pending").exists());
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    let result = stw(&ws, &["commit", "--tracked", "-m", "tracked"]);
    assert!(result.status.success(), "{result:?}");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "?? new");
    git(&ws, &["add", "new"]);
    git(&ws, &["commit", "-qm", "other"]);
    assert_eq!(git(&ws, &["show", "HEAD:a"]), "changed");
    fs::write(ws.join("a"), "later").unwrap();
    fs::write(ws.join("named"), "first").unwrap();
    git(&ws, &["add", "-N", "named"]);
    assert!(stw(&ws, &["commit", "-m", "selected", "--", "named"])
        .status
        .success());
    assert_eq!(git(&ws, &["show", "HEAD:named"]), "first");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "M a");
    fs::write(ws.join("intent"), "intent").unwrap();
    git(&ws, &["add", "-N", "intent"]);
    json(&ws, &["commit", "-m", "rest"], 0);
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
}

#[test]
fn worktree_commit_preserves_staging_and_an_existing_lock() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    let index = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"])).join("index");
    let lock = index.with_extension("lock");
    fs::write(ws.join("a"), "staged").unwrap();
    git(&ws, &["add", "a"]);
    fs::write(ws.join("a"), "later").unwrap();
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let bytes = fs::read(&index).unwrap();
    let out = stw(&ws, &["commit", "-m", "refused"]);
    assert!(!out.status.success());
    let advice = String::from_utf8_lossy(&out.stderr);
    assert!(advice.contains("git status"), "{advice}");
    assert!(!advice.contains("git restore --staged"), "{advice}");
    assert_eq!(fs::read(&index).unwrap(), bytes);
    assert_eq!(git(&ws, &["show", ":a"]), "staged");
    assert_eq!(fs::read_to_string(ws.join("a")).unwrap(), "later");
    git(&ws, &["restore", "--staged", "a"]);
    let bytes = fs::read(&index).unwrap();
    fs::write(&lock, "busy").unwrap();
    assert!(!stw(&ws, &["commit", "-m", "locked"]).status.success());
    assert_eq!(fs::read(&index).unwrap(), bytes);
    assert_eq!(fs::read(&lock).unwrap(), b"busy");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn worktree_commit_uses_git_attributes_and_literal_paths() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    fs::write(ws.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
    fs::write(ws.join("*.txt"), "one\r\ntwo\r\n").unwrap();
    fs::write(ws.join("other.txt"), "not selected\n").unwrap();
    git(&ws, &["add", "-N", ":(literal)*.txt", ".gitattributes"]);
    json(
        &ws,
        &[
            "commit",
            "-m",
            "text",
            "--tracked",
            "--",
            "*.txt",
            ".gitattributes",
        ],
        0,
    );
    assert_eq!(git(&ws, &["show", "HEAD:*.txt"]), "one\ntwo");
    assert_eq!(fs::read(ws.join("*.txt")).unwrap(), b"one\r\ntwo\r\n");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "?? other.txt");
    fs::write(ws.join("a"), "other edit").unwrap();
    fs::remove_file(ws.join("*.txt")).unwrap();
    json(
        &ws,
        &["commit", "-m", "delete", "--tracked", "--", "*.txt"],
        0,
    );
    assert_eq!(git(&ws, &["show", "HEAD:a"]), "a");
    assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "");
    assert_eq!(git(&ws, &["diff", "--name-only"]), "a");
}

#[test]
fn worktree_commit_ignores_excluded_files_and_requires_a_named_removal() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    fs::write(fx.path.join(".git/info/exclude"), "ignored\n").unwrap();
    fs::write(ws.join("ignored"), "private").unwrap();
    fs::write(ws.join("a"), "edit\n").unwrap();
    json(&ws, &["commit", "-m", "edit"], 0);
    fs::remove_file(ws.join("a")).unwrap();
    for flags in [vec![], vec!["--tracked"]] {
        let mut args = vec!["commit", "-m", "delete"];
        args.extend(flags);
        let doc = json(&ws, &args, 2);
        assert_eq!(doc["error"]["code"], "missing-paths");
        assert_eq!(git(&ws, &["show", "HEAD:a"]), "edit");
    }
    json(&ws, &["commit", "-m", "delete", "--", "a"], 0);
    assert_eq!(git(&ws, &["ls-files"]), "");
    assert_eq!(fs::read(ws.join("ignored")).unwrap(), b"private");
}

#[test]
fn worktree_commit_of_named_files_needs_them_tracked_and_ignores_other_new_ones() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    fs::write(ws.join("named"), "first").unwrap();
    fs::write(ws.join("another"), "left").unwrap();
    let doc = json(&ws, &["commit", "-m", "select", "--", "named"], 2);
    assert_eq!(doc["error"]["code"], "not-tracked");
    git(&ws, &["add", "-N", "named"]);
    json(&ws, &["commit", "-m", "select", "--", "named"], 0);
    assert_eq!(git(&ws, &["ls-files"]), "a\nnamed");
}

#[test]
fn worktree_commit_accepts_matching_staged_edits_and_preserves_unselected_ones() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    fs::write(ws.join("new"), "new").unwrap();
    fs::write(ws.join("a"), "changed").unwrap();
    git(&ws, &["add", "a", "new"]);
    let staged = git(&ws, &["ls-files", "-s", "new"]);
    json(&ws, &["commit", "-m", "only a", "--", "a"], 0);
    assert_eq!(git(&ws, &["show", "HEAD:a"]), "changed");
    assert_eq!(git(&ws, &["ls-tree", "HEAD", "new"]), "");
    assert_eq!(git(&ws, &["ls-files", "-s", "new"]), staged);
    assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "new");
    git(&ws, &["mv", "a", "renamed"]);
    json(&ws, &["commit", "-m", "rename and add"], 0);
    assert_eq!(git(&ws, &["show", "HEAD:renamed"]), "changed");
    assert_eq!(git(&ws, &["show", "HEAD:new"]), "new");
    git(&ws, &["rm", "renamed"]);
    json(&ws, &["commit", "-m", "remove"], 0);
    assert_eq!(git(&ws, &["ls-files"]), "new");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
}

#[test]
fn worktree_commit_refuses_a_staged_mode_difference_even_when_not_selected() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    git(&ws, &["update-index", "--chmod=+x", "a"]);
    fs::write(ws.join("other"), "selected").unwrap();
    let index = PathBuf::from(git(&ws, &["rev-parse", "--absolute-git-dir"])).join("index");
    let bytes = fs::read(&index).unwrap();
    let result = json(&ws, &["commit", "-m", "only other", "--", "other"], 2);
    assert_eq!(result["error"]["code"], "staged-changes");
    assert_eq!(fs::read(index).unwrap(), bytes);
}

#[test]
fn worktree_commit_amend_takes_tracked_edits_and_reword_is_named_in_help() {
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    commit(&ws, "b", "first", "feat: b");
    fs::write(ws.join("a"), "updated").unwrap();
    fs::write(ws.join("new"), "new").unwrap();
    let refused = json(&ws, &["amend", "-m", "fix: edit"], 2);
    assert_eq!(refused["error"]["next"], "stw add -- new");
    git(&ws, &["add", "-N", "--", "new"]);
    json(&ws, &["amend", "-m", "fix: edit"], 0);
    assert_eq!(git(&ws, &["show", "HEAD:a"]), "updated");
    assert_eq!(git(&ws, &["show", "HEAD:new"]), "new");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    let help = stw(&ws, &["amend", "--help"]);
    let text = String::from_utf8(help.stdout).unwrap();
    assert!(
        text.contains("message stays") && text.contains("change rewrite reword"),
        "{text}"
    );
    // the help says which command a Change takes: `stw reword` is for Tasks only
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let task_only = stw(&ws, &["reword", "-m", "fix: other"]);
    assert_eq!(task_only.status.code(), Some(2), "{task_only:?}");
    let said = String::from_utf8_lossy(&task_only.stderr);
    assert!(
        said.contains("task-required") && said.contains("stw change rewrite reword --help"),
        "{said}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

/// A removal from tracking is deliberate, whether or not the file is still or again there.
#[test]
fn worktree_commit_takes_a_removal_from_tracking_and_keeps_the_file() {
    for how in [&["rm", "-q", "a"][..], &["rm", "-q", "--cached", "a"]] {
        for named in [false, true] {
            let fx = fixture();
            fs::write(fx.path.join(".git/info/exclude"), "a\n").unwrap();
            let (_, ws) = start(&fx.path);
            git(&ws, how);
            fs::write(ws.join("a"), "local").unwrap();
            let mut args = vec!["commit", "-m", "untrack a"];
            if named {
                args.extend(["--", "a"]);
            }
            json(&ws, &args, 0);
            assert_eq!(git(&ws, &["ls-tree", "--name-only", "HEAD"]), "");
            assert_eq!(git(&ws, &["ls-files"]), "");
            assert_eq!(fs::read(ws.join("a")).unwrap(), b"local");
        }
    }
}

#[test]
fn worktree_commit_allows_naming_a_tracked_gitlink_but_not_its_parent_folder() {
    let source = fixture();
    let fx = fixture();
    git(
        &fx.path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            source.path.to_str().unwrap(),
            "folder/sub",
        ],
    );
    git(&fx.path, &["commit", "-qm", "module"]);
    let (_, ws) = start(&fx.path);
    git(
        &ws,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
        ],
    );
    let sub = ws.join("folder/sub");
    let new = gcommit(&sub, "extra", "next\n", "next");
    fs::write(ws.join("a"), "separate").unwrap();
    let no = json(&ws, &["commit", "-m", "folder", "--", "folder"], 2);
    assert_eq!(no["error"]["code"], "file-required");
    json(&ws, &["commit", "-m", "module", "--", "folder/sub"], 0);
    assert_eq!(git(&ws, &["rev-parse", "HEAD:folder/sub"]), new);
    assert_eq!(git(&ws, &["show", "HEAD:a"]), "a");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "M a");
}

#[test]
fn worktree_commit_ignores_time_only_changes_with_a_matching_staged_edit() {
    use std::time::{Duration, SystemTime};
    let fx = fixture();
    let (_, ws) = start(&fx.path);
    commit(&ws, "b", "unchanged\n", "feat: b");
    for i in 0..20 {
        let content = format!("version {i}");
        fs::write(ws.join("a"), &content).unwrap();
        git(&ws, &["add", "a"]);
        let touched = fs::File::open(ws.join(if i % 2 == 0 { "b" } else { "a" })).unwrap();
        touched
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000 + i))
            .unwrap();
        let out = stw(&ws, &["commit", "-m", "fix: tracked"]);
        assert!(out.status.success(), "attempt {i}: {out:?}");
        assert_eq!(git(&ws, &["show", "HEAD:a"]), content);
        assert_eq!(git(&ws, &["diff", "--cached", "--name-only"]), "");
        assert_eq!(git(&ws, &["show", "HEAD:b"]), "unchanged");
    }
}
