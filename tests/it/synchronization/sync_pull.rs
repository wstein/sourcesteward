//! `stw sync --rebase`, `--autostash` and `--no-autostash` (ports of the Go flags; behavior in
//! `src/sync/pull.rs`; Go cases: `internal/stwsync/pull_test.go`, `stash_test.go`, `sync_test.go`).
//!
//! Harness confinement as in `sync_flags.rs`: every repository lives in a tempdir, git and `stw` run with a scrubbed
//! environment and `HOME` inside the tempdir.
use crate::common::FixtureCommand as _;
use std::path::PathBuf;

use serde_json::Value;

use crate::synchronization::sync_flags::World;

struct D {
    w: World,
    origin: PathBuf,
    ws: PathBuf,
    /// the commit the local branch stood on before `stw` ran
    local: String,
    /// the tip of `origin/main` after the fetch
    upstream: String,
}

fn repo<'a>(v: &'a Value, name: &str) -> &'a Value {
    v["repos"]
        .as_array()
        .unwrap_or_else(|| panic!("no repos in {v}"))
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no repository {name} in {v}"))
}

/// `origin` (bare) has `main` with `base.txt` and `shared.txt`; `ws` (a clone) has one local commit `local.txt` and
/// `origin` one new commit `remote.txt`: `main` is ahead 1 and behind 1 once `ws` has fetched.
fn diverged() -> D {
    let w = World::new();
    let seed = w.p("seed");
    std::fs::create_dir(&seed).unwrap();
    w.git(&seed, &["init", "-q"]);
    w.commit(&seed, "base.txt", "base\n");
    w.commit(&seed, "shared.txt", "one\ntwo\nthree\n");
    let origin = w.p("origin.git");
    w.git(&w.base, &["clone", "-q", "--bare", "seed", "origin.git"]);
    let ws = w.p("ws");
    w.git(&w.base, &["clone", "-q", "origin.git", "ws"]);
    // stw's own git calls read the configuration of the repository, not the `-c` pairs of the harness
    w.git(&ws, &["config", "user.name", "T"]);
    w.git(&ws, &["config", "user.email", "t@example.com"]);
    let local = w.commit(&ws, "local.txt", "local\n");
    let other = w.p("other");
    w.git(&w.base, &["clone", "-q", "origin.git", "other"]);
    w.commit(&other, "remote.txt", "remote\n");
    w.git(&other, &["push", "-q", "origin", "HEAD:main"]);
    let upstream = w.git(&origin, &["rev-parse", "main"]);
    D {
        w,
        origin,
        ws,
        local,
        upstream,
    }
}

fn head(d: &D) -> String {
    d.w.git(&d.ws, &["rev-parse", "HEAD"])
}

fn parents(d: &D, rev: &str) -> usize {
    d.w.git(&d.ws, &["rev-list", "--parents", "-n", "1", rev])
        .split_whitespace()
        .count()
        - 1
}

fn is_ancestor(d: &D, a: &str, b: &str) -> bool {
    d.w.git_try(&d.ws, &["merge-base", "--is-ancestor", a, b]).0
}

#[test]
fn rebase_puts_the_local_commit_on_top_of_the_fetched_upstream() {
    let d = diverged();
    let (code, v, err) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(code, 0, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "rebased", "{r}");
    assert_eq!(v["summary"]["rebased"], 1);
    assert_eq!(v["options"]["rebase"], true);
    assert!(v["options"].get("merge").is_none());
    assert!(v["summary"].get("merged").is_none());
    assert!(v["options"]["autostash"].is_null());
    assert!(is_ancestor(&d, &d.upstream, "HEAD"));
    assert_ne!(head(&d), d.local, "the local commit was rewritten");
    assert_eq!(parents(&d, "HEAD"), 1, "no merge commit");
    assert_eq!(
        d.w.git(&d.ws, &["log", "-1", "--format=%s"]),
        "local.txt: local"
    );
    assert!(d.ws.join("remote.txt").is_file() && d.ws.join("local.txt").is_file());
    // the journal names the run and the entry
    let j = &r["journal"];
    assert_eq!(j["state"], "completed", "{r}");
    assert!(j["recovery_ref"]
        .as_str()
        .unwrap()
        .starts_with("refs/stw/recovery/sync/"));
    assert_eq!(
        d.w.git(&d.ws, &["rev-parse", j["recovery_ref"].as_str().unwrap()]),
        d.local,
        "the recovery ref holds the old tip"
    );
}

#[test]
fn sync_rejects_the_removed_merge_flag_before_fetching() {
    let d = diverged();
    let before = d.w.git(&d.ws, &["rev-parse", "origin/main"]);
    assert_ne!(before, d.upstream);
    for args in [
        &["--merge"][..],
        &["--merge", "--plan"],
        &["--merge", "--autostash"],
        &["--rebase", "--merge"],
    ] {
        let (code, v, err) = d.w.stw(&d.ws, args);
        assert_eq!(code, 2, "{args:?} {v} {err}");
        assert!(err.contains("--merge"), "{err}");
        assert_eq!(head(&d), d.local);
        assert_eq!(d.w.git(&d.ws, &["rev-parse", "origin/main"]), before);
        assert!(!d.ws.join(".git/stw/sync").exists());
    }
}

#[test]
fn a_branch_that_can_be_fast_forwarded_is_fast_forwarded_even_with_rebase() {
    let w = World::new();
    let seed = w.p("seed");
    std::fs::create_dir(&seed).unwrap();
    w.git(&seed, &["init", "-q"]);
    w.commit(&seed, "a.txt", "a\n");
    w.git(&w.base, &["clone", "-q", "--bare", "seed", "origin.git"]);
    w.git(&w.base, &["clone", "-q", "origin.git", "ws"]);
    w.commit(&seed, "b.txt", "b\n");
    w.git(
        &seed,
        &[
            "push",
            "-q",
            w.p("origin.git").to_str().unwrap(),
            "HEAD:main",
        ],
    );
    let ws = w.p("ws");
    let (code, v, err) = w.stw(&ws, &["--rebase"]);
    assert_eq!(code, 0, "{v} {err}");
    assert_eq!(repo(&v, "ws")["result"], "fast-forwarded", "rebase");
    assert_eq!(
        w.git(&ws, &["rev-list", "--merges", "--count", "HEAD"]),
        "0"
    );
}

#[test]
fn without_a_flag_a_diverged_branch_stays_and_the_configuration_is_not_followed() {
    let d = diverged();
    d.w.git(&d.ws, &["config", "pull.rebase", "true"]);
    let (code, v, err) = d.w.stw(&d.ws, &[]);
    assert_eq!(code, 0, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "skip", "{r}");
    let reason = r["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("diverged: ahead 1, behind 1"),
        "{reason}"
    );
    assert!(reason.contains("use --rebase"), "{reason}");
    assert_eq!(head(&d), d.local);
}

#[test]
fn a_plan_with_rebase_changes_nothing_and_says_what_it_would_do() {
    let d = diverged();
    d.w.git(&d.ws, &["fetch", "-q", "origin"]);
    let (code, v, err) = d.w.stw(&d.ws, &["--rebase", "--plan"]);
    assert_eq!(code, 0, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "rebase", "{r}");
    assert!(r["reason"]
        .as_str()
        .unwrap()
        .contains("would rebase 1 local commit(s) onto 1 new"));
    assert_eq!(v["summary"]["would_rebase"], 1);
    assert!(v["summary"].get("would_merge").is_none());
    assert_eq!(head(&d), d.local);
    assert!(!d
        .w
        .git(&d.ws, &["for-each-ref", "refs/stw"])
        .contains("refs/stw"));
}

#[test]
fn local_changes_of_tracked_files_refuse_a_rebase_without_autostash() {
    let d = diverged();
    std::fs::write(d.ws.join("base.txt"), "edited\n").unwrap();
    let (code, v, err) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(code, 0, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "skip", "{r}");
    assert_eq!(
        r["reason"],
        format!("cannot rebase with local changes (use --autostash)")
    );
    assert_eq!(head(&d), d.local);
    assert_eq!(
        std::fs::read_to_string(d.ws.join("base.txt")).unwrap(),
        "edited\n"
    );
    assert!(r.get("journal").is_none(), "nothing was journaled: {r}");
}

#[test]
fn an_untracked_file_is_no_local_change() {
    let d = diverged();
    std::fs::write(d.ws.join("scratch.txt"), "x\n").unwrap();
    let (_, v, _) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(repo(&v, "ws")["result"], "rebased");
    assert!(d.ws.join("scratch.txt").is_file());
}

#[test]
fn sync_autostash_uses_the_same_crlf_conversion_as_the_branch_update() {
    for global in [false, true] {
        let d = diverged();
        if global {
            d.w.git(&d.ws, &["config", "--global", "core.autocrlf", "true"]);
        } else {
            d.w.git(&d.ws, &["config", "core.autocrlf", "true"]);
        }
        d.w.git(&d.ws, &["checkout-index", "-f", "-a"]);
        let file = d.ws.join("base.txt");
        std::fs::write(&file, "staged\r\n").unwrap();
        d.w.git(&d.ws, &["add", "base.txt"]);
        std::fs::write(&file, "pending\r\n").unwrap();
        let (code, v, err) = d.w.stw(&d.ws, &["--rebase", "--autostash"]);
        assert_eq!(code, 0, "global={global}: {v} {err}");
        assert!(repo(&v, "ws")["result"] == "rebased", "{v}");
        assert_eq!(d.w.git(&d.ws, &["show", ":base.txt"]).trim(), "staged");
        assert_eq!(std::fs::read(&file).unwrap(), b"pending\r\n");
        assert_eq!(
            std::fs::read(d.ws.join("remote.txt")).unwrap(),
            b"remote\r\n"
        );
        assert!(d
            .w
            .git(&d.ws, &["for-each-ref", "refs/stw/autostash"])
            .is_empty());
        assert!(d.w.git(&d.ws, &["stash", "list"]).is_empty());
    }
}

#[test]
fn autostash_stashes_the_change_and_puts_it_back() {
    let d = diverged();
    std::fs::write(d.ws.join("base.txt"), "staged\n").unwrap();
    d.w.git(&d.ws, &["add", "base.txt"]);
    std::fs::write(d.ws.join("base.txt"), "edited\n").unwrap();
    let (code, v, err) = d.w.stw(&d.ws, &["--rebase", "--autostash"]);
    assert_eq!(d.w.git(&d.ws, &["show", ":base.txt"]).trim(), "staged");
    assert!(d
        .w
        .git(&d.ws, &["for-each-ref", "refs/stw/autostash"])
        .is_empty());
    assert_eq!(code, 0, "{v} {err}");
    let r = repo(&v, "ws");
    assert!(r["result"] == "rebased", "{r}");
    assert_eq!(v["options"]["autostash"], true);
    assert_eq!(
        std::fs::read_to_string(d.ws.join("base.txt")).unwrap(),
        "edited\n"
    );
    assert!(
        d.w.git(&d.ws, &["stash", "list"]).is_empty(),
        "the stash is empty again"
    );
}

#[test]
fn the_stash_flags_win_over_the_configuration_in_both_directions() {
    // --autostash wins over rebase.autoStash=false
    let d = diverged();
    d.w.git(&d.ws, &["config", "rebase.autoStash", "false"]);
    std::fs::write(d.ws.join("base.txt"), "edited\n").unwrap();
    let (_, v, _) = d.w.stw(&d.ws, &["--rebase", "--autostash"]);
    assert_eq!(repo(&v, "ws")["result"], "rebased");
    // --no-autostash wins over rebase.autoStash=true
    let d = diverged();
    d.w.git(&d.ws, &["config", "rebase.autoStash", "true"]);
    std::fs::write(d.ws.join("base.txt"), "edited\n").unwrap();
    let (_, v, _) = d.w.stw(&d.ws, &["--rebase", "--no-autostash"]);
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "skip", "{r}");
    assert_eq!(v["options"]["autostash"], false);
    // the configuration alone does not stash: the argument vector of git is explicit
    let d = diverged();
    d.w.git(&d.ws, &["config", "rebase.autoStash", "true"]);
    std::fs::write(d.ws.join("base.txt"), "edited\n").unwrap();
    let (_, v, _) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(repo(&v, "ws")["result"], "skip");
    assert!(v["options"]["autostash"].is_null());
}

/// `origin` and `ws` both change line 2 of `shared.txt`.
fn conflicting() -> D {
    let mut d = diverged();
    let other = d.w.p("other");
    d.w.git(&other, &["pull", "-q", "--ff-only", "origin", "main"]);
    std::fs::write(other.join("shared.txt"), "one\nREMOTE\nthree\n").unwrap();
    d.w.git(&other, &["commit", "-q", "-a", "-m", "remote edit"]);
    d.w.git(&other, &["push", "-q", "origin", "HEAD:main"]);
    std::fs::write(d.ws.join("shared.txt"), "one\nLOCAL\nthree\n").unwrap();
    d.w.git(&d.ws, &["commit", "-q", "-a", "-m", "local edit"]);
    d.local = head(&d);
    d.upstream = d.w.git(&d.origin, &["rev-parse", "main"]);
    d
}

#[test]
fn a_rebase_conflict_is_left_in_progress_and_exits_one() {
    let d = conflicting();
    let (code, v, err) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(code, 1, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "conflict", "{r}");
    assert!(r["reason"]
        .as_str()
        .unwrap()
        .contains("git rebase --continue"));
    assert!(r["detail"].as_str().is_some_and(|t| !t.is_empty()), "{r}");
    assert_eq!(v["summary"]["conflicts"], 1);
    assert!(d.ws.join(".git/rebase-merge").is_dir() || d.ws.join(".git/rebase-apply").is_dir());
    assert_eq!(r["journal"]["state"], "failed");
    // the owner finishes it the way git says
    d.w.git(&d.ws, &["rebase", "--abort"]);
    assert_eq!(head(&d), d.local);
}

/// Exercise the command printed by sync from the repository that owns the pin.
fn edits(d: &D, args: &[&str], code: i32) -> Value {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", &d.w.home)
        .current_dir(&d.ws)
        .arg("edits")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn sync_pin_restore_respects_the_linked_checkout_lock_and_checkout_line_endings() {
    let d = conflicting();
    let linked = d.w.p("side");
    d.w.git(
        &d.ws,
        &[
            "worktree",
            "add",
            "-b",
            "side",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    d.w.git(
        &linked,
        &["branch", "--set-upstream-to=origin/main", "side"],
    );
    d.w.git(&linked, &["config", "core.autocrlf", "true"]);
    d.w.git(&linked, &["checkout-index", "-f", "-a"]);
    let file = linked.join("base.txt");
    std::fs::write(&file, "staged\r\n").unwrap();
    d.w.git(&linked, &["add", "base.txt"]);
    std::fs::write(&file, "pending\r\n").unwrap();
    let (rc, report, err) = d.w.stw(&linked, &["--rebase", "--autostash"]);
    assert_eq!(rc, 1, "{report}: {err}");
    let rows = edits(&d, &["list"], 0);
    let pin = rows["edits"][0]["ref"]
        .as_str()
        .unwrap_or_else(|| panic!("{report} {rows}"));
    assert!(
        pin.starts_with("refs/stw/autostash/sync-73696465/"),
        "{pin}"
    );
    let busy = edits(&d, &["restore", pin], 2);
    assert_eq!(busy["error"]["code"], "worktree-missing", "{busy}");
    d.w.git(&linked, &["rebase", "--abort"]);
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(d.ws.join(".git/stw/changes/sync.flock"))
        .unwrap();
    lock.lock().unwrap();
    for action in ["restore", "drop"] {
        let blocked = edits(&d, &[action, pin], 2);
        assert_eq!(blocked["error"]["code"], "change-busy", "{blocked}");
    }
    lock.unlock().unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), b"base\r\n");
    let refused = edits(&d, &["restore", pin], 2);
    assert_eq!(refused["error"]["code"], "worktree-missing", "{refused}");
    let owner = pin.split('/').nth(3).unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", &d.w.home)
        .current_dir(&d.ws)
        .args(["change", "recover", owner, pin, "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let recovered: Value = serde_json::from_slice(&output.stdout).unwrap();
    let recovered = PathBuf::from(recovered["data"]["items"][0]["worktree"].as_str().unwrap());
    assert_eq!(d.w.git(&recovered, &["show", ":base.txt"]), "staged");
    assert_eq!(
        std::fs::read(recovered.join("base.txt")).unwrap(),
        b"pending\r\n"
    );
    assert_eq!(std::fs::read(&file).unwrap(), b"base\r\n");
    assert_eq!(std::fs::read(d.ws.join("base.txt")).unwrap(), b"base\n");
    assert_eq!(edits(&d, &["list"], 0)["edits"], rows["edits"]);
    edits(&d, &["drop", pin], 0);
    assert_eq!(edits(&d, &["list"], 0)["edits"], serde_json::json!([]));
}

#[test]
fn a_stopped_sync_names_the_pin_and_keeps_edits_out_of_the_git_conflict() {
    let d = conflicting();
    std::fs::write(d.ws.join("base.txt"), "pending\n").unwrap();
    let (code, v, err) = d.w.stw(&d.ws, &["--rebase", "--autostash"]);
    assert_eq!(code, 1, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "conflict", "{r}");
    let pin = d.w.git(
        &d.ws,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/stw/autostash/sync",
        ],
    );
    assert!(pin.starts_with("refs/stw/autostash/sync/"), "{r}");
    assert!(
        r["reason"]
            .as_str()
            .unwrap()
            .contains(&format!("stw edits restore {}", pin.trim())),
        "{r}"
    );
    assert_eq!(
        d.w.git(&d.ws, &["show", &format!("{}:base.txt", pin.trim())])
            .trim(),
        "pending"
    );
    d.w.git(&d.ws, &["--rebase".trim_start_matches('-'), "--abort"]);
    assert!(d.w.git(&d.ws, &["stash", "list"]).is_empty());
    assert!(d.w.git(&d.ws, &["status", "--porcelain"]).is_empty());
    edits(&d, &["restore", pin.trim()], 0);
    assert_eq!(
        std::fs::read_to_string(d.ws.join("base.txt")).unwrap(),
        "pending\n"
    );
    assert!(d.w.git(&d.ws, &["stash", "list"]).is_empty());
}

#[test]
fn a_conflict_while_the_stash_is_put_back_is_an_autostash_conflict() {
    let d = diverged();
    let other = d.w.p("other");
    d.w.git(&other, &["pull", "-q", "--ff-only", "origin", "main"]);
    std::fs::write(other.join("shared.txt"), "one\nREMOTE\nthree\n").unwrap();
    d.w.git(&other, &["commit", "-q", "-a", "-m", "remote edit"]);
    d.w.git(&other, &["push", "-q", "origin", "HEAD:main"]);
    std::fs::write(d.ws.join("shared.txt"), "one\nLOCAL\nthree\n").unwrap();
    let (code, v, err) = d.w.stw(&d.ws, &["--rebase", "--autostash"]);
    assert_eq!(code, 1, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "autostash-conflict", "{r}");
    let pin = d.w.git(
        &d.ws,
        &["for-each-ref", "--format=%(refname)", "refs/stw/autostash"],
    );
    assert!(pin.starts_with("refs/stw/autostash/"), "{r}");
    // `edits restore` refuses on the new head: only the recovery command is named, and the pin once.
    let reason = r["reason"].as_str().unwrap();
    let recover = format!("stw change recover sync {}", pin.trim());
    assert!(reason.contains(&recover), "{r}");
    assert_eq!(reason.matches(pin.trim()).count(), 1, "{r}");
    assert!(!reason.contains("edits restore"), "{r}");
    assert_eq!(
        edits(&d, &["restore", pin.trim()], 2)["error"]["code"],
        "edits-conflict"
    );
    assert!(d.w.git(&d.ws, &["stash", "list"]).is_empty());
    assert!(d.w.git(&d.ws, &["status", "--porcelain"]).is_empty());
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", &d.w.home)
        .current_dir(&d.ws)
        .args(recover.split(' ').skip(1))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        d.w.git(&d.ws, &["show", &format!("{}:shared.txt", pin.trim())])
            .trim(),
        "one\nLOCAL\nthree"
    );
    assert!(is_ancestor(&d, &d.upstream_after(), "HEAD"));
}

impl D {
    fn upstream_after(&self) -> String {
        self.w.git(&self.origin, &["rev-parse", "main"])
    }
}

#[test]
fn sync_restore_moves_a_rebased_branch_back() {
    let d = diverged();
    let (_, v, _) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(repo(&v, "ws")["result"], "rebased");
    assert_ne!(head(&d), d.local);
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", &d.w.home)
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .current_dir(&d.w.base)
        .args(["sync", "restore", "--json", "--root"])
        .arg(&d.ws)
        .output()
        .unwrap();
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    assert_eq!(head(&d), d.local, "restore moved the branch to the old tip");
}

#[test]
fn no_hook_of_the_repository_runs() {
    let d2 = diverged();
    let hooks = d2.ws.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let marker = d2.w.p("hook-ran");
    for h in [
        "pre-rebase",
        "post-rewrite",
        "post-merge",
        "pre-merge-commit",
        "commit-msg",
    ] {
        let p = hooks.join(h);
        std::fs::write(
            &p,
            format!("#!/bin/sh\necho {h} >> \"{}\"\n", marker.display()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (_, v, _) = d2.w.stw(&d2.ws, &["--rebase"]);
    assert!(repo(&v, "ws")["result"] == "rebased", "{v}");
    assert!(!marker.exists(), "a hook ran");
}

#[test]
fn a_merge_driver_in_the_repository_config_refuses_the_run() {
    let d = diverged();
    d.w.git(&d.ws, &["config", "merge.mine.driver", "true %O %A %B"]);
    let (code, v, _) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(code, 1, "{v}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "error", "{r}");
    assert_eq!(head(&d), d.local);
}

#[test]
fn a_filter_driver_in_the_repository_config_refuses_the_run() {
    let d = diverged();
    d.w.git(&d.ws, &["config", "filter.x.smudge", "cat"]);
    let (code, v, _) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(code, 1, "{v}");
    assert_eq!(repo(&v, "ws")["result"], "error");
    assert_eq!(head(&d), d.local);
}

#[test]
fn the_flags_exclude_each_other_and_are_refused_with_restore() {
    let d = diverged();
    let (code, _, err) = d.w.stw(&d.ws, &["--autostash", "--no-autostash"]);
    assert_eq!(code, 2, "{err}");
    for flag in ["--rebase", "--autostash", "--no-autostash"] {
        let o = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .fixture_env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &d.w.home)
            .current_dir(&d.w.base)
            .args(["sync", flag, "restore", "--root"])
            .arg(&d.ws)
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(2), "{flag}");
        assert!(String::from_utf8_lossy(&o.stderr)
            .contains(&format!("{flag} does not apply to stw sync restore")));
    }
    assert_eq!(head(&d), d.local);
}

#[test]
fn the_identity_flags_need_rules_and_a_well_formed_identity() {
    let d = diverged();
    let (code, _, err) =
        d.w.stw(&d.ws, &["--owner-identity", "Eve <eve@example.org>"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("apply to --rules only"), "{err}");
    let (code, _, err) =
        d.w.stw(&d.ws, &["--allowed-committer", "Eve <eve@example.org>"]);
    assert_eq!(code, 2, "{err}");
    let (code, _, err) =
        d.w.stw(&d.ws, &["--rules", "--owner-identity", "no brackets"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--owner-identity"), "{err}");
    let (code, _, err) = d.w.stw(&d.ws, &["--rules", "--allowed-committer", "<a@b>"]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("--allowed-committer"), "{err}");
}

#[test]
fn a_stack_branch_that_a_rebase_does_not_own_stays_where_it_is() {
    // `--no-update-refs`: a local branch at the old tip is not moved by the rebase of `main`
    let d = diverged();
    // the configuration asks git to move the branches below the rebased one; stw pins it off
    d.w.git(&d.ws, &["config", "rebase.updateRefs", "true"]);
    d.w.git(&d.ws, &["branch", "stack", "HEAD"]);
    let (_, v, _) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(repo(&v, "ws")["result"], "rebased");
    assert_eq!(d.w.git(&d.ws, &["rev-parse", "stack"]), d.local);
}

// ---------------------------------------------------------------------------------------------------------
// what the configuration of the repository cannot change
// ---------------------------------------------------------------------------------------------------------

fn executable(path: &std::path::Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn a_rebase_flattens_a_local_merge_commit_whatever_rebase_rebase_merges_says() {
    let d = diverged();
    d.w.git(&d.ws, &["checkout", "-q", "-b", "side"]);
    d.w.commit(&d.ws, "side.txt", "side\n");
    d.w.git(&d.ws, &["checkout", "-q", "main"]);
    d.w.git(
        &d.ws,
        &["merge", "-q", "--no-ff", "-m", "local merge", "side"],
    );
    d.w.git(&d.ws, &["config", "rebase.rebaseMerges", "true"]);
    assert_eq!(
        d.w.git(&d.ws, &["rev-list", "--merges", "--count", "main"]),
        "1"
    );
    let (code, v, err) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(code, 0, "{v} {err}");
    assert_eq!(repo(&v, "ws")["result"], "rebased", "{v}");
    assert_eq!(
        d.w.git(&d.ws, &["rev-list", "--merges", "--count", "main"]),
        "0",
        "the merge commit was kept although stw asked for a linear rebase"
    );
}

fn with_submodule() -> D {
    let d = diverged();
    let subsrc = d.w.p("subsrc");
    std::fs::create_dir(&subsrc).unwrap();
    d.w.git(&subsrc, &["init", "-q"]);
    d.w.commit(&subsrc, "s.txt", "s\n");
    d.w.git(
        &d.ws,
        &["submodule", "add", "-q", subsrc.to_str().unwrap(), "sub"],
    );
    d.w.git(&d.ws, &["commit", "-q", "-m", "add sub"]);
    d
}

#[test]
fn sync_pin_restore_leaves_dirty_submodule_and_unrelated_loose_files() {
    let d = with_submodule();
    std::fs::write(d.ws.join("base.txt"), "pending\n").unwrap();
    let oid = d.w.git(&d.ws, &["stash", "create"]);
    let pin = "refs/stw/autostash/sync/stash-20261228T120000Z-010203040506";
    d.w.git(&d.ws, &["update-ref", pin, &oid]);
    d.w.git(&d.ws, &["restore", "base.txt"]);
    let sub = d.ws.join("sub/s.txt");
    std::fs::write(&sub, "inside\n").unwrap();
    let loose = d.ws.join("new.txt");
    std::fs::write(&loose, "keep\n").unwrap();
    std::fs::write(d.ws.join(".git/info/exclude"), "ignored.txt\n").unwrap();
    std::fs::write(d.ws.join("ignored.txt"), "ignored work\n").unwrap();
    edits(&d, &["restore", pin, "--dry-run"], 0);
    edits(&d, &["restore", pin], 0);
    assert_eq!(std::fs::read_to_string(&loose).unwrap(), "keep\n");
    assert_eq!(
        std::fs::read_to_string(d.ws.join("ignored.txt")).unwrap(),
        "ignored work\n"
    );
    assert_eq!(std::fs::read_to_string(&sub).unwrap(), "inside\n");
    assert_eq!(
        std::fs::read_to_string(d.ws.join("base.txt")).unwrap(),
        "pending\n"
    );
    assert_eq!(d.w.git(&d.ws, &["rev-parse", pin]), oid);
}

#[test]
fn regression_nested_repository_blocks_restore_preview_and_apply() {
    let d = diverged();
    let nested = d.ws.join("nest");
    std::fs::create_dir(&nested).unwrap();
    std::fs::write(nested.join("file"), b"saved\n").unwrap();
    d.w.git(&d.ws, &["add", "nest/file"]);
    let oid = d.w.git(&d.ws, &["stash", "create"]);
    let pin = "refs/stw/autostash/sync/stash-20261228T120000Z-010203040506";
    d.w.git(&d.ws, &["update-ref", pin, &oid]);
    d.w.git(&d.ws, &["reset", "--hard", "-q", "HEAD"]);
    std::fs::create_dir(&nested).unwrap();
    d.w.git(&nested, &["init", "-q"]);
    std::fs::write(nested.join("keep"), b"nested work\n").unwrap();
    let index = std::fs::read(d.ws.join(".git/index")).unwrap();
    let preview = edits(&d, &["restore", pin, "--dry-run"], 0);
    assert!(
        preview["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "nest/"),
        "{preview}"
    );
    let refused = edits(&d, &["restore", pin], 2);
    assert_eq!(
        refused["error"]["code"], "untracked-in-the-way",
        "{refused}"
    );
    assert_eq!(
        std::fs::read(nested.join("keep")).unwrap(),
        b"nested work\n"
    );
    assert!(nested.join(".git").is_dir());
    assert_eq!(std::fs::read(d.ws.join(".git/index")).unwrap(), index);
    assert_eq!(d.w.git(&d.ws, &["rev-parse", pin]), oid);
    std::fs::rename(&nested, d.ws.join("nest-backup")).unwrap();
    edits(&d, &["restore", pin], 0);
    assert_eq!(std::fs::read(nested.join("file")).unwrap(), b"saved\n");
    assert_eq!(
        std::fs::read(d.ws.join("nest-backup/keep")).unwrap(),
        b"nested work\n"
    );
}

#[test]
fn sync_pin_restore_refuses_untracked_case_collision_without_writes() {
    let d = diverged();
    d.w.git(&d.ws, &["config", "core.ignorecase", "true"]);
    std::fs::write(d.ws.join("Foo"), "saved\n").unwrap();
    d.w.git(&d.ws, &["add", "Foo"]);
    let oid = d.w.git(&d.ws, &["stash", "create"]);
    let pin = "refs/stw/autostash/sync/stash-20261228T120000Z-010203040506";
    d.w.git(&d.ws, &["update-ref", pin, &oid]);
    d.w.git(&d.ws, &["reset", "--hard", "-q", "HEAD"]);
    std::fs::write(d.ws.join("foo"), "local\n").unwrap();
    let index = std::fs::read(d.ws.join(".git/index")).unwrap();
    let preview = edits(&d, &["restore", pin, "--dry-run"], 0);
    assert!(
        preview["conflicts"].as_array().is_some_and(|paths| paths
            .iter()
            .any(|path| path.as_str().is_some_and(|s| s.eq_ignore_ascii_case("foo")))),
        "{preview}"
    );
    let refused = edits(&d, &["restore", pin], 2);
    assert!(
        refused["error"]["code"] == "untracked-in-the-way"
            || refused["error"]["code"] == "edits-conflict",
        "{refused}"
    );
    assert_eq!(std::fs::read(d.ws.join("foo")).unwrap(), b"local\n");
    assert_eq!(std::fs::read(d.ws.join(".git/index")).unwrap(), index);
    assert_eq!(d.w.git(&d.ws, &["rev-parse", pin]), oid);
}

#[test]
fn sync_autostash_leaves_submodule_edits_and_moved_checkouts_alone() {
    for moved in [false, true] {
        for other in [false, true] {
            let d = with_submodule();
            let sub = d.ws.join("sub");
            if moved {
                d.w.git(&sub, &["commit", "-q", "--allow-empty", "-m", "moved"]);
            } else {
                std::fs::write(sub.join("s.txt"), "pending\n").unwrap();
            }
            let before = d.w.git(&sub, &["rev-parse", "HEAD"]);
            if other {
                std::fs::write(d.ws.join("base.txt"), "pending\n").unwrap();
            }
            let (code, v, err) = d.w.stw(&d.ws, &["--rebase", "--autostash"]);
            assert_eq!(code, 0, "moved={moved} other={other}: {v} {err}");
            assert!(repo(&v, "ws")["result"] == "rebased", "{v}");
            assert_eq!(d.w.git(&sub, &["rev-parse", "HEAD"]), before);
            assert_eq!(
                std::fs::read_to_string(sub.join("s.txt")).unwrap(),
                if moved { "s\n" } else { "pending\n" }
            );
            assert_eq!(
                std::fs::read_to_string(d.ws.join("base.txt")).unwrap(),
                if other { "pending\n" } else { "base\n" }
            );
            assert!(d.w.git(&d.ws, &["stash", "list"]).is_empty());
            assert!(d
                .w
                .git(&d.ws, &["for-each-ref", "refs/stw/autostash"])
                .is_empty());
        }
    }
}

#[test]
fn a_changed_submodule_is_no_local_change_for_the_gate() {
    let d = with_submodule();
    // the submodule moves on: the superproject shows a modified gitlink
    d.w.git(
        &d.ws.join("sub"),
        &["commit", "-q", "--allow-empty", "-m", "moved"],
    );
    assert!(d.w.git(&d.ws, &["status", "--porcelain"]).contains("M sub"));
    // the offline plan (it does not fetch) says the same as the run; the first gate decides it
    d.w.git(&d.ws, &["fetch", "-q", "origin"]);
    let (_, v, _) = d.w.stw(&d.ws, &["--rebase", "--plan", "--offline"]);
    assert_eq!(repo(&v, "ws")["result"], "rebase", "{v}");
    let (code, v, err) = d.w.stw(&d.ws, &["--rebase"]);
    assert_eq!(code, 0, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "rebased", "{r}");
    assert!(is_ancestor(&d, &d.upstream, "HEAD"));
}

#[test]
fn a_submodule_that_cannot_be_read_does_not_stop_the_gate_or_the_run_of_the_superproject() {
    // `status::changes_opts(.., ignore_submodule_changes = true)` serves the gate; Go: `--ignore-submodules=all`
    let d = diverged();
    let subsrc = d.w.p("subsrc");
    std::fs::create_dir(&subsrc).unwrap();
    d.w.git(&subsrc, &["init", "-q"]);
    d.w.commit(&subsrc, "s.txt", "s\n");
    d.w.git(
        &d.ws,
        &["submodule", "add", "-q", subsrc.to_str().unwrap(), "sub"],
    );
    d.w.git(&d.ws, &["commit", "-q", "-m", "add sub"]);
    // the checkout of the submodule can no longer be read: its `.git` file points nowhere
    std::fs::write(d.ws.join("sub/.git"), "gitdir: /nonexistent/stw/gitdir\n").unwrap();
    d.w.git(&d.ws, &["fetch", "-q", "origin"]);
    let (_, v, _) = d.w.stw(&d.ws, &["--rebase", "--plan"]);
    let r = repo(&v, "ws");
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(r["dirty_files"], 0, "{r}");
    assert!(r["result"] == "rebase", "{r}");
    let (_, v, err) = d.w.stw(&d.ws, &["--rebase"]);
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "rebased", "{r} {err}");
    assert!(is_ancestor(&d, &d.upstream, "HEAD"));
}

// ---------------------------------------------------------------------------------------------------------
// a git that answers in a way the real one rarely does (a wrapper first in PATH), and the retention
// ---------------------------------------------------------------------------------------------------------

/// `stw sync` with a `git` wrapper first in `PATH`: `rebase` runs `on_update` (shell text, `$REAL` is the real
/// git, `$2` the repository), every other call goes to the real git.
fn stw_with_git(d: &D, on_update: &str, args: &[&str]) -> (i32, Value, String) {
    let real = String::from_utf8(
        std::process::Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let dir = d.w.p("fakebin");
    std::fs::create_dir_all(&dir).unwrap();
    executable(
        &dir.join("git"),
        &format!(
            "#!/bin/sh\nREAL={}\ncase \" $* \" in\n  *\" rebase \"*)\n{on_update}\n    ;;\n  *) exec \"$REAL\" \"$@\" ;;\nesac\n",
            real.trim()
        ),
    );
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", path)
        .env("HOME", &d.w.home)
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .current_dir(&d.w.base)
        .arg("sync")
        .args(args)
        .args(["--json", "--root"])
        .arg(&d.ws)
        .output()
        .unwrap();
    (
        o.status.code().unwrap_or(-1),
        serde_json::from_slice(&o.stdout).unwrap_or(Value::Null),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

#[test]
fn a_result_that_does_not_contain_the_upstream_tip_is_raced() {
    let d = diverged();
    // git "succeeds" but the branch got a new commit that is not on top of the upstream
    let (code, v, err) = stw_with_git(
        &d,
        "    \"$REAL\" -C \"$2\" -c user.name=T -c user.email=t@example.com commit -q --allow-empty -m x\n    exit 0",
        &["--rebase"],
    );
    assert_eq!(code, 1, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "error", "{r}");
    assert_eq!(r["error"], "raced", "{r}");
    assert_eq!(r["journal"]["state"], "failed");
    // and git that changes nothing at all is raced too
    let d = diverged();
    let (code, v, _) = stw_with_git(&d, "    exit 0", &["--rebase"]);
    assert_eq!(code, 1, "{v}");
    assert_eq!(repo(&v, "ws")["error"], "raced");
}

#[test]
fn a_refusal_for_local_changes_is_a_skip_and_any_other_failure_is_an_error() {
    let d = diverged();
    let (code, v, err) = stw_with_git(
        &d,
        "    echo 'error: cannot rebase: You have unstaged changes.' >&2\n    exit 1",
        &["--rebase"],
    );
    assert_eq!(code, 0, "{v} {err}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "skip", "{r}");
    assert!(
        r["reason"]
            .as_str()
            .unwrap()
            .starts_with("git refused: error: cannot rebase"),
        "{r}"
    );
    assert_eq!(r["journal"]["state"], "failed");
    let d = diverged();
    let (code, v, _) = stw_with_git(
        &d,
        "    echo 'fatal: boom' >&2\n    exit 128",
        &["--rebase"],
    );
    assert_eq!(code, 1, "{v}");
    let r = repo(&v, "ws");
    assert_eq!(r["result"], "error", "{r}");
    assert!(
        r["error"]
            .as_str()
            .unwrap()
            .starts_with("git-failed: fatal: boom"),
        "{r}"
    );
}

#[test]
fn the_journal_keeps_the_ten_latest_runs_after_rebases_too() {
    let d = diverged();
    let other = d.w.p("other");
    for k in 0..11 {
        let (code, v, err) = d.w.stw(&d.ws, &["--rebase"]);
        assert_eq!(code, 0, "run {k}: {v} {err}");
        assert_eq!(repo(&v, "ws")["result"], "rebased", "run {k}");
        // the next divergence
        d.w.commit(&d.ws, &format!("l{k}.txt"), "l\n");
        d.w.commit(&other, &format!("r{k}.txt"), "r\n");
        d.w.git(&other, &["push", "-q", "origin", "HEAD:main"]);
    }
    let dir = d.ws.join(".git/stw/sync");
    let n = std::fs::read_dir(&dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .ends_with(".json")
        })
        .count();
    assert_eq!(n, 10, "records in {}", dir.display());
}

#[test]
fn an_old_git_refuses_rebase_before_creating_a_journal() {
    let d = diverged();
    d.w.git(&d.ws, &["fetch", "-q", "origin"]);
    let bin = d.w.p("old-bin");
    std::fs::create_dir(&bin).unwrap();
    executable(&bin.join("git"), "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'git version 2.20.0'; exit 0; fi\nexit 99\n");
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env(
            "PATH",
            format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()),
        )
        .env("HOME", &d.w.home)
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .current_dir(&d.w.base)
        .args(["sync", "--rebase", "--offline", "--json", "--root"])
        .arg(&d.ws)
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(1), "{v}");
    let record = repo(&v, "ws");
    assert!(
        record["error"].as_str().unwrap().contains("needs Git"),
        "{record}"
    );
    assert!(record["journal"].is_null(), "{record}");
    assert_eq!(
        d.w.git(&d.ws, &["for-each-ref", "refs/stw/recovery/sync/"]),
        ""
    );
    assert_eq!(head(&d), d.local);
}

#[test]
fn sync_pin_restore_hints_work_from_the_workspace_root() {
    let d = conflicting();
    let root = d.ws.parent().unwrap();
    d.w.git(root, &["init", "-q"]);
    d.w.git(root, &["add", "ws"]);
    d.w.git(root, &["commit", "-qm", "workspace"]);
    std::fs::write(d.ws.join("base.txt"), "pending\n").unwrap();
    let run = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .fixture_env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &d.w.home)
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let report = run(&["sync", "--repo", "ws", "--rebase", "--autostash", "--json"]);
    let json: Value = serde_json::from_str(&report).unwrap();
    let reason = repo(&json, "ws")["reason"].as_str().unwrap();
    let restore = reason.split_once("Run stw ").expect(reason).1;
    d.w.git(&d.ws, &["rebase", "--abort"]);
    let status = run(&["status", "--offline"]);
    let preview = status
        .lines()
        .find_map(|line| line.split_once("(stw edits restore "))
        .expect(&status)
        .1
        .trim_end_matches(')');
    assert!(
        restore.contains("--repo ws") && preview.contains("--repo ws"),
        "{restore} {preview}"
    );
    let preview = format!("edits restore {preview}");
    assert!(run(&preview.split_whitespace().collect::<Vec<_>>()).contains(d.ws.to_str().unwrap()));
    assert!(
        !d.ws.join("base.txt").exists()
            || std::fs::read(d.ws.join("base.txt")).unwrap() != b"pending\n"
    );
    run(&restore.split_whitespace().collect::<Vec<_>>());
    assert_eq!(std::fs::read(d.ws.join("base.txt")).unwrap(), b"pending\n");
}

#[test]
fn killed_sync_autostash_names_the_pin_and_preserves_each_layer() {
    for step in [
        "autostash-before-clean",
        "autostash-before-publish",
        "autostash-after-publish",
    ] {
        for next in ["pull", "sync"] {
            let d = diverged();
            std::fs::write(d.ws.join("base.txt"), b"staged work\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(
                    d.ws.join("base.txt"),
                    std::fs::Permissions::from_mode(0o755),
                )
                .unwrap();
            }
            d.w.git(&d.ws, &["add", "base.txt"]);
            std::fs::write(d.ws.join("shared.txt"), b"unstaged work\n").unwrap();
            std::fs::write(d.ws.join("untracked.txt"), b"untracked work\n").unwrap();
            let killed = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
                .fixture_env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", &d.w.home)
                .env("STW_TEST_JOURNAL_NO_FSYNC", "1")
                .env("STW_UNDO_KILL_AT", step)
                .current_dir(&d.ws)
                .args(["sync", "--rebase", "--autostash", "--json", "--root"])
                .arg(&d.ws)
                .output()
                .unwrap();
            assert!(killed.status.code().is_none(), "{step}: {killed:?}");
            let pin = d.w.git(
                &d.ws,
                &[
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/stw/autostash/sync/",
                ],
            );
            assert!(pin.starts_with("refs/stw/autostash/sync/"), "{step}: {pin}");
            let pin_oid = d.w.git(&d.ws, &["rev-parse", &pin]);
            let listed = edits(&d, &["list"], 0);
            assert!(
                listed["edits"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|entry| { entry["ref"] == pin && entry["oid"] == pin_oid }),
                "{step}: {listed}"
            );
            let backup = d.w.p("backup");
            let copied = std::process::Command::new("cp")
                .fixture_env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .arg("-a")
                .arg(&d.ws)
                .arg(&backup)
                .output()
                .unwrap();
            assert!(copied.status.success(), "{copied:?}");
            assert_eq!(d.w.git(&backup, &["rev-parse", &pin]), pin_oid);
            assert_eq!(
                std::fs::read(backup.join("untracked.txt")).unwrap(),
                b"untracked work\n"
            );
            let recovery = d.w.git(
                &d.ws,
                &[
                    "for-each-ref",
                    "--format=%(objectname)",
                    "refs/stw/recovery/sync/",
                ],
            );
            assert!(
                recovery.lines().any(|id| id == d.local.as_str()),
                "{step}: {recovery}"
            );
            #[cfg(unix)]
            assert!(d
                .w
                .git(&d.ws, &["ls-tree", &format!("{pin}^2"), "base.txt"])
                .starts_with("100755 "));
            assert_eq!(
                d.w.git(&d.ws, &["show", &format!("{pin}^2:base.txt")]),
                "staged work"
            );
            assert_eq!(
                d.w.git(&d.ws, &["show", &format!("{pin}:shared.txt")]),
                "unstaged work"
            );
            assert_eq!(
                std::fs::read(d.ws.join("untracked.txt")).unwrap(),
                b"untracked work\n"
            );
            let before_retry = head(&d);
            if step == "autostash-after-publish" {
                assert!(is_ancestor(&d, &d.upstream, &before_retry));
            } else {
                assert_eq!(before_retry, d.local);
            }
            let index = std::fs::read(d.ws.join(".git/index")).unwrap();
            let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_stw"));
            command
                .fixture_env_clear()
                .env("PATH", std::env::var_os("PATH").unwrap())
                .env("HOME", &d.w.home)
                .current_dir(&d.ws)
                .arg(next);
            if next == "sync" {
                command.args(["--json", "--root"]).arg(&d.ws);
            }
            let result = command.output().unwrap();
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&result.stdout),
                String::from_utf8_lossy(&result.stderr)
            );
            assert!(
                text.contains(pin.as_str())
                    && text.contains("stw edits list")
                    && text.contains("stw edits restore"),
                "{step} {next}: {text}"
            );
            assert_eq!(d.w.git(&d.ws, &["rev-parse", &pin]), pin_oid);
            assert_eq!(
                std::fs::read(d.ws.join("untracked.txt")).unwrap(),
                b"untracked work\n"
            );
            assert_eq!(std::fs::read(d.ws.join(".git/index")).unwrap(), index);
            if step == "autostash-before-clean" {
                assert_eq!(d.w.git(&d.ws, &["show", ":base.txt"]), "staged work");
                #[cfg(unix)]
                assert!(d
                    .w
                    .git(&d.ws, &["ls-files", "--stage", "base.txt"])
                    .starts_with("100755 "));
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    assert_eq!(
                        std::fs::metadata(d.ws.join("base.txt")).unwrap().mode() & 0o777,
                        0o755
                    );
                }
                assert_eq!(
                    std::fs::read(d.ws.join("shared.txt")).unwrap(),
                    b"unstaged work\n"
                );
            } else {
                edits(&d, &["restore", &pin, "--dry-run"], 0);
                edits(&d, &["restore", &pin], 0);
                assert_eq!(d.w.git(&d.ws, &["show", ":base.txt"]), "staged work");
                #[cfg(unix)]
                assert!(d
                    .w
                    .git(&d.ws, &["ls-files", "--stage", "base.txt"])
                    .starts_with("100755 "));
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    assert_eq!(
                        std::fs::metadata(d.ws.join("base.txt")).unwrap().mode() & 0o777,
                        0o755
                    );
                }
                assert_eq!(
                    std::fs::read(d.ws.join("shared.txt")).unwrap(),
                    b"unstaged work\n"
                );
                assert_eq!(
                    std::fs::read(d.ws.join("untracked.txt")).unwrap(),
                    b"untracked work\n"
                );
                assert_eq!(d.w.git(&d.ws, &["rev-parse", &pin]), pin_oid);
            }
        }
    }
}

#[test]
fn edits_list_reports_metadata_for_both_layers_and_unknown_objects() {
    let d = diverged();
    let base = head(&d);
    std::fs::write(d.ws.join("base.txt"), b"staged work\n").unwrap();
    d.w.git(&d.ws, &["add", "base.txt"]);
    // The worktree returns to the base, but its staged layer is still different.
    std::fs::write(d.ws.join("base.txt"), b"base\n").unwrap();
    std::fs::write(d.ws.join("shared.txt"), b"unstaged work\n").unwrap();
    std::fs::write(d.ws.join("untracked.txt"), b"not saved\n").unwrap();
    let oid = d.w.git(&d.ws, &["stash", "create"]);
    let pin = "refs/stw/autostash/sync/stash-20261228T120000Z-010203040506";
    d.w.git(&d.ws, &["update-ref", pin, &oid]);
    let missing = "refs/stw/autostash/sync/stash-20261228T120001Z-010203040506";
    let loose_ref = d.ws.join(".git").join(missing);
    std::fs::create_dir_all(loose_ref.parent().unwrap()).unwrap();
    std::fs::write(&loose_ref, b"1111111111111111111111111111111111111111\n").unwrap();
    let incomplete = "refs/stw/autostash/sync/stash-20261228T120002Z-010203040506";
    let tree = d.w.git(&d.ws, &["write-tree"]);
    let root_commit = d.w.git(&d.ws, &["commit-tree", &tree, "-m", "not a stash"]);
    d.w.git(&d.ws, &["update-ref", incomplete, &root_commit]);

    let list = edits(&d, &["list"], 0);
    let rows = list["edits"].as_array().unwrap();
    let row = rows.iter().find(|row| row["ref"] == pin).unwrap();
    assert_eq!(row["oid"], oid);
    assert_eq!(row["base"], base);
    assert_eq!(
        row["files"], 2,
        "both layers count, without double-counting a path: {row}"
    );
    let time = row["time"].as_str().expect("creation time");
    let expected_time = d.w.git(&d.ws, &["show", "-s", "--format=%cI", pin]);
    assert_eq!(time, expected_time.replace('Z', "+00:00"), "{row}");
    let unknown = rows.iter().find(|row| row["ref"] == missing).unwrap();
    for key in ["time", "base", "files"] {
        assert!(
            unknown.get(key).is_some_and(Value::is_null),
            "{key}: {unknown}"
        );
    }
    let partial = rows.iter().find(|row| row["ref"] == incomplete).unwrap();
    assert_eq!(
        partial["time"],
        d.w.git(&d.ws, &["show", "-s", "--format=%cI", &root_commit])
            .replace('Z', "+00:00")
    );
    assert!(
        partial.get("base").is_some_and(Value::is_null)
            && partial.get("files").is_some_and(Value::is_null),
        "{partial}"
    );

    let text = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", &d.w.home)
        .current_dir(&d.ws)
        .args(["edits", "list"])
        .output()
        .unwrap();
    assert!(text.status.success(), "{text:?}");
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains(pin)
            && text.contains(base.as_str())
            && text.contains(time)
            && text.contains("2 files"),
        "{text}"
    );
    let missing_line = text
        .lines()
        .find(|line| line.contains(missing))
        .expect(&text);
    assert_eq!(missing_line.matches("unknown").count(), 3, "{missing_line}");
    let incomplete_line = text
        .lines()
        .find(|line| line.contains(incomplete))
        .expect(&text);
    assert_eq!(
        incomplete_line.matches("unknown").count(),
        2,
        "{incomplete_line}"
    );
    assert_eq!(d.w.git(&d.ws, &["rev-parse", pin]), oid);
    assert_eq!(
        std::fs::read(d.ws.join("untracked.txt")).unwrap(),
        b"not saved\n"
    );
}

#[test]
fn a_stopped_rebase_is_continued_before_restoring_the_saved_edits() {
    let d = conflicting();
    std::fs::write(d.ws.join("base.txt"), b"staged work\n").unwrap();
    d.w.git(&d.ws, &["add", "base.txt"]);
    std::fs::write(d.ws.join("untracked.txt"), b"untracked work\n").unwrap();
    let (code, output, error) = d.w.stw(&d.ws, &["--rebase", "--autostash"]);
    assert_eq!(code, 1, "{output} {error}");
    assert_eq!(repo(&output, "ws")["result"], "conflict");
    let pin = d.w.git(
        &d.ws,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/stw/autostash/sync/",
        ],
    );
    let oid = d.w.git(&d.ws, &["rev-parse", &pin]);
    assert!(d.ws.join(".git/rebase-merge").is_dir() || d.ws.join(".git/rebase-apply").is_dir());
    std::fs::write(d.ws.join("shared.txt"), b"one\nRESOLVED\nthree\n").unwrap();
    d.w.git(&d.ws, &["add", "shared.txt"]);
    d.w.git(&d.ws, &["-c", "core.editor=true", "rebase", "--continue"]);
    assert!(!d.ws.join(".git/rebase-merge").exists() && !d.ws.join(".git/rebase-apply").exists());
    assert!(is_ancestor(&d, &d.upstream, "HEAD"));
    edits(&d, &["restore", &pin, "--dry-run"], 0);
    edits(&d, &["restore", &pin], 0);
    assert_eq!(d.w.git(&d.ws, &["show", ":base.txt"]), "staged work");
    assert_eq!(
        std::fs::read(d.ws.join("untracked.txt")).unwrap(),
        b"untracked work\n"
    );
    assert_eq!(d.w.git(&d.ws, &["rev-parse", &pin]), oid);
}

#[test]
fn sync_pin_restore_ignores_an_untracked_path_unchanged_in_both_saved_layers() {
    let d = diverged();
    std::fs::write(d.ws.join("base.txt"), b"saved staged\n").unwrap();
    d.w.git(&d.ws, &["add", "base.txt"]);
    let oid = d.w.git(&d.ws, &["stash", "create"]);
    let pin = "refs/stw/autostash/sync/stash-20261228T120000Z-010203040506";
    d.w.git(&d.ws, &["update-ref", pin, &oid]);
    d.w.git(
        &d.ws,
        &[
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "--",
            "base.txt",
        ],
    );
    d.w.git(&d.ws, &["rm", "-q", "shared.txt"]);
    d.w.git(&d.ws, &["commit", "-qm", "delete unrelated file"]);
    let before = head(&d);
    std::fs::write(d.ws.join("shared.txt"), b"untracked work\n").unwrap();
    let preview = edits(&d, &["restore", pin, "--dry-run"], 0);
    assert_eq!(preview["conflicts"], serde_json::json!([]), "{preview}");
    edits(&d, &["restore", pin], 0);
    assert_eq!(d.w.git(&d.ws, &["show", ":base.txt"]), "saved staged");
    assert_eq!(
        std::fs::read(d.ws.join("shared.txt")).unwrap(),
        b"untracked work\n"
    );
    assert_eq!(head(&d), before);
    assert_eq!(d.w.git(&d.ws, &["rev-parse", pin]), oid);
}

#[test]
fn a_sync_pin_never_follows_a_reused_worktree_registration() {
    let d = diverged();
    d.w.git(&d.ws, &["checkout", "--detach"]);
    let old = d.w.p("old/side");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    d.w.git(&d.ws, &["worktree", "add", old.to_str().unwrap(), "main"]);
    let old_admin = d.w.git(&old, &["rev-parse", "--absolute-git-dir"]);
    std::fs::write(old.join("base.txt"), b"original edits\n").unwrap();
    let killed = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", &d.w.home)
        .env("STW_TEST_JOURNAL_NO_FSYNC", "1")
        .env("STW_UNDO_KILL_AT", "autostash-before-publish")
        .current_dir(&old)
        .args(["sync", "--rebase", "--autostash", "--json", "--root"])
        .arg(&old)
        .output()
        .unwrap();
    assert!(killed.status.code().is_none(), "{killed:?}");
    let pin = d.w.git(
        &old,
        &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"],
    );
    assert!(pin.starts_with("refs/stw/autostash/sync-"), "{pin}");
    let oid = d.w.git(&old, &["rev-parse", &pin]);
    assert_eq!(d.w.git(&old, &["status", "--porcelain"]), "");
    d.w.git(&d.ws, &["worktree", "remove", old.to_str().unwrap()]);
    let fresh = d.w.p("new/side");
    std::fs::create_dir_all(fresh.parent().unwrap()).unwrap();
    d.w.git(
        &d.ws,
        &[
            "worktree",
            "add",
            "-qb",
            "fresh",
            fresh.to_str().unwrap(),
            "HEAD",
        ],
    );
    let new_admin = d.w.git(&fresh, &["rev-parse", "--absolute-git-dir"]);
    assert_eq!(
        old_admin, new_admin,
        "Git must actually reuse the registration"
    );
    std::fs::write(fresh.join("other"), b"foreign\n").unwrap();
    d.w.git(&fresh, &["add", "other"]);
    d.w.git(&fresh, &["commit", "-qm", "foreign branch"]);
    let before_head = d.w.git(&fresh, &["rev-parse", "HEAD"]);
    let before_index = std::fs::read(PathBuf::from(&new_admin).join("index")).unwrap();
    let before_refs = d.w.git(
        &fresh,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    let before_file = std::fs::read(fresh.join("base.txt")).unwrap();
    let invoke = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
            .fixture_env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &d.w.home)
            .current_dir(&fresh)
            .args(args)
            .output()
            .unwrap()
    };
    let advice = invoke(&["pull", "--dry-run"]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&advice.stdout),
        String::from_utf8_lossy(&advice.stderr)
    );
    assert!(
        !text.contains(&format!("stw edits restore {pin}")),
        "{text}"
    );
    let owner = pin.split('/').nth(3).unwrap();
    let recovery = format!("stw change recover {owner} {pin}");
    assert!(text.contains(&recovery), "{text}");
    let list = invoke(&["edits", "list", "--json"]);
    let list: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
    let row = list["edits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["ref"] == pin)
        .unwrap();
    assert_eq!(row["origin"], "unverified", "{list}");
    assert_eq!(row["recovery"], recovery, "{list}");
    for args in [
        vec!["edits", "restore", &pin, "--dry-run", "--json"],
        vec!["edits", "restore", &pin, "--json"],
    ] {
        let output = invoke(&args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert_eq!(std::fs::read(fresh.join("base.txt")).unwrap(), before_file);
        assert_eq!(
            std::fs::read(PathBuf::from(&new_admin).join("index")).unwrap(),
            before_index
        );
        assert_eq!(d.w.git(&fresh, &["rev-parse", "HEAD"]), before_head);
        assert_eq!(d.w.git(&fresh, &["rev-parse", &pin]), oid);
        assert_eq!(
            d.w.git(
                &fresh,
                &["for-each-ref", "--format=%(refname) %(objectname)"]
            ),
            before_refs
        );
    }
    let recovered = invoke(&["change", "recover", owner, &pin, "--json"]);
    assert!(recovered.status.success(), "{recovered:?}");
    let recovered: serde_json::Value = serde_json::from_slice(&recovered.stdout).unwrap();
    let recovered = PathBuf::from(recovered["data"]["items"][0]["worktree"].as_str().unwrap());
    assert_eq!(
        std::fs::read(recovered.join("base.txt")).unwrap(),
        b"original edits\n"
    );
    assert_eq!(std::fs::read(fresh.join("base.txt")).unwrap(), before_file);
    assert_eq!(d.w.git(&fresh, &["rev-parse", &pin]), oid);
}
