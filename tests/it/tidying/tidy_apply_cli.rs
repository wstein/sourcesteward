//! `stw tidy apply` and `stw tidy restore` as a process: flags, JSON, exit codes, default manifest place,
//! reflog identity of the restored branch.
use crate::common::FixtureCommand as _;
use std::process::{Command, Output};

use crate::common::*;
use serde_json::Value;

fn build() -> Fx {
    let fx = Fx::new();
    let c0 = fx.commit(None, &[("a.txt", Some("a\n"))], "c0");
    let c1 = fx.commit(Some(c0), &[("a.txt", Some("b\n"))], "main work");
    fx.remote("main", c1);
    fx.origin_head("main");
    fx.branch("main", c1);
    fx.set_head("main");
    fx.checkout_head();
    fx.branch("merged-a", c0);
    fx.branch("merged-b", c0);
    let u = fx.commit(Some(c0), &[("u.txt", Some("u\n"))], "unmerged");
    fx.branch("unmerged", u);
    fx
}

fn stw(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("HOME", home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(args)
        .output()
        .unwrap()
}

fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {} {}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    })
}

fn has(fx: &Fx, b: &str) -> bool {
    stw::repo::resolve(&fx.repo(), &format!("refs/heads/{b}")).is_some()
}

#[test]
fn tidy_plan_shows_the_plan_and_changes_nothing() {
    let fx = build();
    let home = scratch();
    let r = path_str(&fx.path);
    let o = stw(home.path(), &["tidy", "plan", "--offline", "--root", &r]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let text = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(text.contains("delete  merged-a"), "{text}");
    assert!(text.contains("read-only: nothing was changed"), "{text}");
    assert!(has(&fx, "merged-a") && has(&fx, "merged-b"));
    assert!(
        std::fs::read_dir(home.path()).unwrap().next().is_none(),
        "no manifest or other file anywhere in HOME"
    );
    let j = json(&stw(
        home.path(),
        &["tidy", "plan", "--offline", "--json", "--root", &r],
    ));
    assert_eq!(j["command"], "tidy-plan");
    assert_eq!(j["read_only"], true);
    assert_eq!(j["summary"]["delete"], 2);
}

#[test]
fn an_invalid_positional_tidy_plan_is_read_and_refused_without_writes() {
    let fx = build();
    let home = scratch();
    let file = home.path().join("not-tidy.json");
    std::fs::write(&file, r#"{"command":"status"}"#).unwrap();
    let o = stw(
        home.path(),
        &[
            "tidy",
            "apply",
            &path_str(&file),
            "--offline",
            "--root",
            &path_str(&fx.path),
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("is not the output of `stw tidy plan --json`")
    );
    assert!(has(&fx, "merged-a") && has(&fx, "merged-b"));
    assert!(!fx.path.join(".git/stw").exists());
}

#[test]
fn tidy_apply_refuses_positional_and_flag_plan_together() {
    let fx = build();
    let home = scratch();
    let file = home.path().join("tidy.json");
    let f = path_str(&file);
    let o = stw(
        home.path(),
        &[
            "tidy",
            "apply",
            &f,
            "--plan",
            &f,
            "--offline",
            "--root",
            &path_str(&fx.path),
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&o.stderr).contains("cannot be used with"));
    assert!(has(&fx, "merged-a") && has(&fx, "merged-b"));
    assert!(!fx.path.join(".git/stw").exists());
}

#[test]
fn tidy_apply_accepts_a_positional_plan_with_no_actions() {
    let fx = Fx::new();
    let c0 = fx.commit(None, &[("a.txt", Some("a\n"))], "c0");
    fx.remote("main", c0);
    fx.origin_head("main");
    fx.branch("main", c0);
    fx.set_head("main");
    fx.checkout_head();
    let home = scratch();
    let r = path_str(&fx.path);
    let file = home.path().join("tidy.json");
    let plan = stw(
        home.path(),
        &["tidy", "plan", "--offline", "--json", "--root", &r],
    );
    assert_eq!(plan.status.code(), Some(0));
    assert_eq!(json(&plan)["summary"]["delete"], 0);
    std::fs::write(&file, &plan.stdout).unwrap();
    let f = path_str(&file);
    for plan_args in [&[f.as_str()][..], &["--plan", f.as_str()][..], &[][..]] {
        let mut args = vec!["tidy", "apply", "--offline", "--json", "--root", &r];
        args.extend_from_slice(plan_args);
        let o = stw(home.path(), &args);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{plan_args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        assert_eq!(json(&o)["summary"]["deleted"], 0);
        assert_eq!(fx.tip("main"), c0);
    }
}

#[test]
fn tidy_apply_deletes_without_any_confirmation_flag() {
    let fx = build();
    let home = scratch();
    let r = path_str(&fx.path);
    let md = path_str(&home.path().join("m"));
    let j = json(&stw(
        home.path(),
        &[
            "tidy",
            "apply",
            "--offline",
            "--json",
            "--root",
            &r,
            "--manifest-dir",
            &md,
        ],
    ));
    assert_eq!(j["command"], "tidy-apply");
    assert!(j.get("dry_run").is_none(), "{j}");
    assert_eq!(j["read_only"], false);
    assert_eq!(j["schema_version"], 3);
    assert_eq!(j["summary"]["deleted"], 2);
    assert!(j["summary"].get("would_delete").is_none());
    assert!(!has(&fx, "merged-a") && !has(&fx, "merged-b"));
    assert!(has(&fx, "unmerged"));
    assert!(home.path().join("m").is_dir(), "the manifest is written");
    let dump = j.to_string();
    assert!(
        !dump.contains("next_steps") && !dump.contains("git -C"),
        "state only: {dump}"
    );
}

#[test]
fn bare_tidy_shows_usage_and_yes_is_not_a_flag() {
    let fx = build();
    let home = scratch();
    let r = path_str(&fx.path);
    // no subcommand: usage, exit 2, no plan, nothing changed
    for args in [
        vec!["tidy"],
        vec!["tidy", "--offline", "--root", &r],
        vec!["tidy", "--json", "--root", &r],
    ] {
        let o = stw(home.path(), &args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(o.stdout.is_empty(), "{args:?} printed a plan");
        assert!(has(&fx, "merged-a"), "{args:?}");
    }
    let o = stw(home.path(), &["tidy"]);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("Usage:") && err.contains("plan") && err.contains("apply"),
        "{err}"
    );
    assert!(err.contains("Exit codes:"), "{err}");
    for args in [
        vec!["tidy", "apply", "--yes", "--offline", "--root", &r],
        vec!["tidy", "plan", "--yes", "--offline", "--root", &r],
    ] {
        let o = stw(home.path(), &args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(o.stdout.is_empty(), "{args:?}");
        assert!(has(&fx, "merged-a"), "{args:?} must delete nothing");
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(err.contains("unexpected argument '--yes'"), "{err}");
    }
}

#[test]
fn plan_file_then_apply_then_restore() {
    apply_plan_file_then_restore(false);
}

#[test]
fn positional_plan_file_then_apply_then_restore() {
    apply_plan_file_then_restore(true);
}

fn apply_plan_file_then_restore(positional: bool) {
    let fx = build();
    let home = scratch();
    let r = path_str(&fx.path);
    let md = path_str(&home.path().join("m"));
    let plan = stw(
        home.path(),
        &["tidy", "plan", "--offline", "--json", "--root", &r],
    );
    let file = home.path().join("plan.json");
    std::fs::write(&file, &plan.stdout).unwrap();
    let f = path_str(&file);
    // merged-b moves after the plan
    let u = fx.tip("unmerged");
    fx.branch("merged-b", u);
    let mut args = vec!["tidy", "apply", "--json", "--offline", "--root", &r];
    if !positional {
        args.push("--plan");
    }
    args.extend([f.as_str(), "--manifest-dir", md.as_str()]);
    let o = stw(home.path(), &args);
    assert_eq!(o.status.code(), Some(0));
    let j = json(&o);
    assert_eq!(j["summary"]["deleted"], 1);
    assert_eq!(j["summary"]["skipped"], 1);
    assert!(!has(&fx, "merged-a"));
    assert_eq!(fx.tip("merged-b"), u);
    let run = j["run"].as_str().unwrap().to_string();
    assert!(std::path::Path::new(j["repos"][0]["manifest"].as_str().unwrap()).is_file());
    // restore, twice
    let o = stw(
        home.path(),
        &[
            "tidy",
            "restore",
            "--json",
            "--manifest-dir",
            &md,
            "--run",
            &run,
        ],
    );
    assert_eq!(o.status.code(), Some(0));
    let j = json(&o);
    assert_eq!(j["command"], "tidy-restore");
    assert_eq!(j["summary"]["restored"], 1);
    assert!(!j.to_string().contains("git -C"), "state only");
    assert!(has(&fx, "merged-a"));
    let j = json(&stw(
        home.path(),
        &["tidy", "restore", "--json", "--manifest-dir", &md],
    ));
    assert_eq!(j["summary"]["already_present"], 1);
    assert_eq!(j["summary"]["restored"], 0);
}

#[test]
fn the_manifest_goes_to_the_user_data_directory_by_default() {
    let fx = build();
    let home = scratch();
    let r = path_str(&fx.path);
    let o = stw(home.path(), &["tidy", "apply", "--offline", "--root", &r]);
    assert_eq!(o.status.code(), Some(0));
    let dir = if cfg!(target_os = "macos") {
        home.path()
            .join("Library/Application Support/stw/manifests")
    } else {
        home.path().join(".local/share/stw/manifests")
    };
    let n = std::fs::read_dir(&dir).unwrap().count();
    assert_eq!(n, 1, "one manifest file in {}", dir.display());
    // the manifest is not kept in the repository; only the journal of operations and the op log directory (stw's own ref lines) are there
    let names = |p: &std::path::Path| -> Vec<std::ffi::OsString> {
        let mut v: Vec<_> = std::fs::read_dir(p)
            .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
            .flatten()
            .map(|e| e.file_name())
            .collect();
        v.sort();
        v
    };
    assert_eq!(names(&fx.path.join(".git/stw")), ["journal", "oplog"]);
    assert_eq!(names(&fx.path.join(".git/stw/oplog")), ["refs.log"]);
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(
        !text.contains("next:") && !text.contains("git "),
        "no commands in the output: {text}"
    );
}

#[test]
fn a_file_that_is_not_a_plan_is_a_usage_error() {
    let fx = build();
    let home = scratch();
    let file = home.path().join("x.json");
    std::fs::write(&file, "{\"command\": \"status\"}").unwrap();
    let o = stw(
        home.path(),
        &[
            "tidy",
            "apply",
            "--offline",
            "--root",
            &path_str(&fx.path),
            "--plan",
            &path_str(&file),
        ],
    );
    assert_eq!(o.status.code(), Some(2));
    assert!(has(&fx, "merged-a"));
}

#[test]
fn restore_without_any_manifest_is_a_usage_error() {
    let home = scratch();
    let o = stw(
        home.path(),
        &[
            "tidy",
            "restore",
            "--manifest-dir",
            &path_str(&home.path().join("none")),
        ],
    );
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn restore_exits_1_when_something_was_not_restored() {
    let fx = build();
    let home = scratch();
    let r = path_str(&fx.path);
    let md = path_str(&home.path().join("m"));
    stw(
        home.path(),
        &[
            "tidy",
            "apply",
            "--offline",
            "--root",
            &r,
            "--manifest-dir",
            &md,
        ],
    );
    let u = fx.tip("unmerged");
    fx.branch("merged-a", u);
    let o = stw(home.path(), &["tidy", "restore", "--manifest-dir", &md]);
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&o.stdout).contains("not-overwritten"));
}

#[test]
fn the_restored_branch_carries_the_reflog_identity_rules() {
    for (setup, expect) in [
        (None, "stw <stw@localhost>"),
        (
            Some(("Cfg Name", "cfg@example.com")),
            "Cfg Name <cfg@example.com>",
        ),
    ] {
        let fx = build();
        fx.strip_identity();
        if let Some((n, e)) = setup {
            fx.set_identity(n, e);
        }
        let home = scratch();
        let r = path_str(&fx.path);
        let md = path_str(&home.path().join("m"));
        stw(
            home.path(),
            &[
                "tidy",
                "apply",
                "--offline",
                "--root",
                &r,
                "--manifest-dir",
                &md,
            ],
        );
        assert!(!has(&fx, "merged-a"));
        let o = stw(home.path(), &["tidy", "restore", "--manifest-dir", &md]);
        assert_eq!(o.status.code(), Some(0));
        assert_eq!(fx.last_reflog_identity("refs/heads/merged-a"), expect);
    }
}

#[test]
fn backup_days_reaches_plan_and_apply() {
    let fx = build();
    let c0 = fx.tip("merged-a");
    let b = fx.commit(Some(c0), &[("o.txt", Some("old\n"))], "old backup");
    fx.branch("backup/x", b); // the fixture commit is from 2023: old for 7 days, not for 100000
    let home = scratch();
    let r = path_str(&fx.path);
    let md = path_str(&home.path().join("m"));
    let plan = |d: &str| {
        json(&stw(
            home.path(),
            &[
                "tidy",
                "plan",
                "--offline",
                "--json",
                "--all",
                "--root",
                &r,
                "--backup-days",
                d,
            ],
        ))
    };
    let find = |j: &Value| {
        j["repos"][0]["branches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["branch"] == "backup/x")
            .unwrap()
            .clone()
    };
    assert_eq!(find(&plan("7"))["decision"], "delete");
    assert_eq!(find(&plan("7"))["proof"], "backup-older-than-days");
    assert_eq!(find(&plan("100000"))["decision"], "keep");
    let o = stw(
        home.path(),
        &[
            "tidy",
            "apply",
            "--offline",
            "--root",
            &r,
            "--manifest-dir",
            &md,
            "--backup-days",
            "100000",
        ],
    );
    assert_eq!(o.status.code(), Some(0));
    assert!(has(&fx, "backup/x"), "young enough for 100000 days");
    stw(
        home.path(),
        &[
            "tidy",
            "apply",
            "--offline",
            "--root",
            &r,
            "--manifest-dir",
            &md,
        ],
    );
    assert!(!has(&fx, "backup/x"));
}

#[test]
fn apply_and_restore_call_no_git_gh_or_ssh() {
    use std::os::unix::fs::PermissionsExt;
    let fx = build();
    let home = scratch();
    let shims = home.path().join("shims");
    std::fs::create_dir_all(&shims).unwrap();
    let log = home.path().join("calls.log");
    for t in ["git", "gh", "ssh", "git-upload-pack"] {
        let p = shims.join(t);
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\necho \"{t} $*\" >> '{}'\nexit 99\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .fixture_env_clear()
            .env("HOME", home.path())
            .env("PATH", format!("{}:/usr/bin:/bin", shims.display()))
            .args(args)
            .output()
            .unwrap()
    };
    let r = path_str(&fx.path);
    let md = path_str(&home.path().join("m"));
    assert_eq!(
        run(&[
            "tidy",
            "apply",
            "--offline",
            "--root",
            &r,
            "--manifest-dir",
            &md
        ])
        .status
        .code(),
        Some(0)
    );
    assert!(!has(&fx, "merged-a"));
    assert_eq!(
        run(&["tidy", "restore", "--manifest-dir", &md])
            .status
            .code(),
        Some(0)
    );
    assert!(has(&fx, "merged-a"));
    assert!(
        !log.exists(),
        "a shim was called: {:?}",
        std::fs::read_to_string(&log)
    );
}

#[test]
fn tidy_moves_only_clean_landed_worktrees_and_reopen_restores_them() {
    use crate::changes::change::{commit, fixture, git, json as change, start};
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "done", "done", "done");
    change(&ws, &["land", &id], 0);
    let (open, active) = start(&fx.path);
    let (abandoned, _) = start(&fx.path);
    let closed = change(&fx.path, &["abandon", &abandoned], 0);
    let home = scratch();
    let run = |cmd, dir: &std::path::Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .fixture_env_clear()
            .env("HOME", home.path())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .current_dir(dir)
            .args([
                "tidy",
                cmd,
                "--offline",
                "--root",
                &path_str(&fx.path),
                "--json",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        json(&out)
    };
    let plan = run("plan", &fx.path);
    let folders = plan["repos"][0]["landed_worktrees"].as_array().unwrap();
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0]["id"], id);
    assert!(folders[0]["bytes"].as_u64().unwrap() > 0);
    assert!(folders[0]["blocker"].is_null(), "{plan}");
    let kept = |doc: Value, why: &str| {
        let item = &doc["repos"][0]["landed_worktrees"][0];
        assert_eq!(item["action"], "skipped", "{doc}");
        assert!(item["reason"].as_str().unwrap().contains(why), "{doc}");
        assert!(ws.is_dir());
    };
    kept(run("apply", &ws), "caller-in-worktree");
    // A replacement cannot borrow the original worktree's registration.
    let real_ws = ws.with_extension("parked");
    std::fs::rename(&ws, &real_ws).unwrap();
    std::os::unix::fs::symlink(&real_ws, &ws).unwrap();
    let replaced = run("apply", &fx.path);
    assert!(replaced["repos"][0].get("landed_worktrees").is_none());
    assert!(real_ws.join("done").is_file());
    std::fs::remove_file(&ws).unwrap();
    std::fs::rename(&real_ws, &ws).unwrap();
    // A clean checkout at another commit also stays.
    let original = git(&ws, &["rev-parse", "HEAD"]);
    git(&ws, &["checkout", "-q", "--detach", "HEAD^"]);
    kept(run("apply", &fx.path), "worktree head moved");
    git(&ws, &["checkout", "-q", "--detach", &original]);
    std::fs::write(ws.join("draft"), "local").unwrap();
    kept(run("apply", &fx.path), "uncommitted-work");
    std::fs::remove_file(ws.join("draft")).unwrap();
    git(&fx.path, &["worktree", "lock", &path_str(&ws)]);
    kept(run("apply", &fx.path), "worktree-locked");
    git(&fx.path, &["worktree", "unlock", &path_str(&ws)]);
    #[cfg(target_os = "linux")]
    {
        let mut child = Command::new("sleep")
            .arg("60")
            .current_dir(&ws)
            .spawn()
            .unwrap();
        let result = run("apply", &fx.path);
        let _ = child.kill();
        child.wait().unwrap();
        kept(result, "process-running");
    }
    let done = run("apply", &fx.path);
    assert_eq!(
        done["repos"][0]["landed_worktrees"][0]["action"], "trashed",
        "{done}"
    );
    assert!(!ws.exists());
    assert!(active.is_dir());
    assert!(std::path::Path::new(
        closed["data"]["items"][0]["changes"][0]["trash"]
            .as_str()
            .unwrap()
    )
    .is_dir());
    change(&active, &["show", &open], 0);
    let back = change(&fx.path, &["reopen", &id], 0);
    assert_eq!(back["data"]["items"][0]["changes"][0]["from"], "trash");
    assert!(ws.join("done").is_file());
}

#[test]
fn saved_landed_plan_reports_ignored_files_and_respects_the_record_and_blockers() {
    use crate::changes::change::{commit, git, json as change, start};
    let fx = crate::changes::change_close::repo();
    let (id, ws) = start(&fx.path);
    commit(&ws, "tracked", "content", "done");
    change(&ws, &["land", &id], 0);
    std::fs::write(ws.join(".env"), "private").unwrap();
    std::fs::write(ws.join("build.log"), "log").unwrap();
    let home = scratch();
    let file = home.path().join("saved");
    let run = |cmd, as_json: bool, plan: Option<&Value>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_stw"));
        c.fixture_env_clear()
            .env("HOME", home.path())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .current_dir(&fx.path)
            .args(["tidy", cmd, "--offline", "--root", &path_str(&fx.path)]);
        if as_json {
            c.arg("--json");
        }
        if let Some(doc) = plan {
            std::fs::write(&file, doc.to_string()).unwrap();
            c.arg(&file);
        }
        let result = c.output().unwrap();
        assert!(result.status.success(), "{result:?}");
        if as_json {
            json(&result)
        } else {
            Value::String(String::from_utf8(result.stdout).unwrap())
        }
    };
    let plan = run("plan", true, None);
    let warning = |doc: &Value| {
        let row = &doc["repos"][0]["landed_worktrees"][0];
        assert_eq!(row["ignored_count"], 2, "{doc}");
        assert_eq!(
            row["ignored_paths"],
            serde_json::json!([".env", "build.log"])
        );
    };
    warning(&plan);
    assert_eq!(plan["summary"]["landed_to_trash"], 1);
    let text = run("plan", false, None);
    for marker in ["2 ignored", ".env", "build.log", "3 days"] {
        assert!(text.as_str().unwrap().contains(marker), "{text}");
    }
    for key in ["record", "path", "id", "head"] {
        let mut changed = plan.clone();
        changed["repos"][0]["landed_worktrees"][0][key] = Value::String("different".to_string());
        let response = run("apply", true, Some(&changed));
        assert_eq!(response["summary"]["skipped"], 1, "{response}");
        assert!(ws.is_dir());
    }
    std::fs::write(ws.join("edit"), "wip").unwrap();
    let blocked = run("plan", true, None);
    assert_eq!(blocked["summary"]["landed_to_trash"], 0);
    std::fs::remove_file(ws.join("edit")).unwrap();
    let skipped = run("apply", true, Some(&blocked));
    assert_eq!(skipped["summary"]["skipped"], 1, "{skipped}");
    assert!(ws.is_dir());
    git(&ws, &["checkout", "-q", "--detach", "HEAD^"]);
    let moved = run("apply", true, Some(&plan));
    assert_eq!(moved["summary"]["skipped"], 1, "{moved}");
    git(&ws, &["checkout", "-q", "--detach", "main"]);
    // Make the checkout dirty after the initial status call but before the locked check.
    let bin = scratch();
    let path = crate::changes::change::fake_git_wrapping(
        bin.path(),
        "status --porcelain",
        "",
        &format!("echo local > '{}/new-draft'", ws.display()),
    );
    let failed = Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("HOME", home.path())
        .env("PATH", path)
        .current_dir(&fx.path)
        .args([
            "tidy",
            "apply",
            "--offline",
            "--root",
            &path_str(&fx.path),
            "--json",
        ])
        .output()
        .unwrap();
    let report = json(&failed);
    assert_eq!(report["summary"]["failed"], 1, "{report}");
    assert_eq!(failed.status.code(), Some(1));
    assert!(report.to_string().contains("uncommitted-work"), "{report}");
    assert_eq!(
        std::fs::read_to_string(ws.join("new-draft")).unwrap(),
        "local\n"
    );
    std::fs::remove_file(ws.join("new-draft")).unwrap();
    let applied = run("apply", true, Some(&plan));
    warning(&applied);
    assert_eq!(applied["summary"]["trashed"], 1, "{applied}");
    change(&fx.path, &["reopen", &id], 0);
    assert_eq!(std::fs::read_to_string(ws.join(".env")).unwrap(), "private");
    change(&ws, &["land", &id], 0);
    let text = run("apply", false, None);
    for marker in ["2 ignored", ".env", "build.log", "3 days", "1 trashed"] {
        assert!(text.as_str().unwrap().contains(marker), "{text}");
    }
}
