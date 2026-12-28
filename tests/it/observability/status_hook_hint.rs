//! `stw status`: the hint "op log hooks not installed" (docs/oplog-format.md, 11, question 21). One line under a
//! repository of the text and the additive JSON field `oplog_hooks`; only a hint, nothing is installed or written, the
//! exit code does not change.
use crate::common::FixtureCommand as _;
use std::process::{Command, Output};

use crate::common::*;
use serde_json::{json, Value};

const POST: &str = "post-rewrite";
const REF: &str = "reference-transaction";
const MISSING_BOTH: &str =
    "    op log hooks: not installed (post-rewrite, reference-transaction); install with: stw oplog hooks install\n";

fn stw_in(fx: &Fx, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        .fixture_env_clear()
        .env("PATH", "/nonexistent")
        .env("HOME", "/nonexistent")
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .current_dir(&fx.path)
        .args(args)
        .output()
        .unwrap()
}

fn status(fx: &Fx) -> (i32, String) {
    let o = stw_in(fx, &["status", "--root", &path_str(&fx.path), "--offline"]);
    (
        o.status.code().unwrap(),
        String::from_utf8_lossy(&o.stdout).into_owned(),
    )
}

fn status_json(fx: &Fx) -> Value {
    let o = stw_in(
        fx,
        &[
            "status",
            "--root",
            &path_str(&fx.path),
            "--offline",
            "--json",
        ],
    );
    serde_json::from_slice(&o.stdout).unwrap()
}

fn hooks(v: &Value) -> Value {
    v["data"]["repos"][0]["oplog_hooks"].clone()
}

fn fixture() -> Fx {
    let fx = status_fixture();
    fx.write_plain(".git/info/.keep", "");
    fx
}

fn install(fx: &Fx) {
    let o = stw_in(fx, &["oplog", "hooks", "install", "--yes"]);
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

fn hooks_dir(fx: &Fx) -> std::path::PathBuf {
    fx.path.join(".git/hooks")
}

#[test]
fn missing_hooks_give_one_line_with_the_install_command() {
    let fx = fixture();
    let (code, t) = status(&fx);
    assert_eq!(code, 0, "{t}");
    assert_eq!(t.matches("op log hooks").count(), 1, "{t}");
    assert!(t.contains(MISSING_BOTH), "{t}");
    assert_eq!(
        hooks(&status_json(&fx)),
        json!({"state": "missing", "reason": null, "missing": [POST, REF]})
    );
}

#[test]
fn both_hooks_ours_show_nothing() {
    let fx = fixture();
    install(&fx);
    let (code, t) = status(&fx);
    assert_eq!(code, 0, "{t}");
    assert!(!t.contains("op log hooks"), "{t}");
    assert_eq!(
        hooks(&status_json(&fx)),
        json!({"state": "installed", "reason": null, "missing": []})
    );
}

#[test]
fn a_linked_worktree_reports_hooks_installed_in_the_common_directory() {
    let fx = fixture();
    install(&fx);
    let wt = add_worktree(&fx, "hook-hint", "main", true, false);
    let repo = stw::repo::open(&wt).unwrap();
    let hint = stw::oplog::hooks::hint_of(&repo);
    assert_eq!(hint.state, "installed");
    assert!(hint.missing.is_empty());
}

#[test]
fn a_non_executable_own_hook_gives_status_advice() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    install(&fx);
    std::fs::set_permissions(
        hooks_dir(&fx).join(POST),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let (_, text) = status(&fx);
    assert!(text.contains("not executable"), "{text}");
    assert!(!text.contains("install with"), "{text}");
    assert_eq!(
        hooks(&status_json(&fx)),
        json!({"state": "blocked", "reason": "hook-not-executable", "missing": []})
    );
}

#[test]
fn hook_status_matches_git_access_for_owner_group_and_other_execute_bits() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    install(&fx);
    let hook = hooks_dir(&fx).join(POST);
    std::fs::write(&hook, "#!/bin/sh\n# stw-oplog-hook v1\nexit 0\n").unwrap();
    for mode in [0o755, 0o644, 0o641, 0o654] {
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(mode)).unwrap();
        let git = Command::new("git")
            .fixture_env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/local/bin")
            .env("HOME", "/nonexistent")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(&fx.path)
            .args(["hook", "run", POST])
            .output()
            .unwrap();
        let executable = git.status.success();
        if mode == 0o755 || mode == 0o644 {
            assert_eq!(
                executable,
                mode == 0o755,
                "Git control mode {mode:o}: {git:?}"
            );
        }
        let detail = stw_in(&fx, &["oplog", "hooks", "status", "--json"]);
        assert!(detail.status.success(), "{detail:?}");
        let detail: Value = serde_json::from_slice(&detail.stdout).unwrap();
        let text = stw_in(&fx, &["oplog", "hooks", "status"]);
        assert!(text.status.success(), "{text:?}");
        let text = String::from_utf8(text.stdout).unwrap();
        let list = text
            .lines()
            .find(|line| line.starts_with("hooks        "))
            .unwrap();
        let listed = list.split_whitespace().any(|name| name == POST);
        let (_, text) = status(&fx);
        let state = hooks(&status_json(&fx));
        let expected = if executable {
            json!({"state": "installed", "reason": null, "missing": []})
        } else {
            json!({"state": "blocked", "reason": "hook-not-executable", "missing": []})
        };
        assert_eq!(
            (
                detail["data"]["hooks"][0]["executable"].clone(),
                listed,
                state
            ),
            (json!(executable), executable, expected),
            "mode {mode:o}: detail, hook list, status state"
        );
        assert_eq!(
            text.contains("not executable"),
            !executable,
            "mode {mode:o}: {text}"
        );
        assert!(!text.contains("install with"), "mode {mode:o}: {text}");
    }
}

#[test]
fn a_hooks_path_that_is_a_regular_file_gives_no_install_advice() {
    let fx = fixture();
    let dir = hooks_dir(&fx);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).unwrap();
    }
    std::fs::write(&dir, "not a directory").unwrap();
    let (_, text) = status(&fx);
    assert!(text.contains("the hooks path is not a directory"), "{text}");
    assert!(!text.contains("install with"), "{text}");
    assert_eq!(
        hooks(&status_json(&fx)),
        json!({"state": "blocked", "reason": "hooks-dir-unusable", "missing": [POST, REF]})
    );
}

#[cfg(unix)]
#[test]
fn an_unreadable_hooks_directory_gives_no_install_advice() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    let dir = hooks_dir(&fx);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = std::fs::read_dir(&dir).is_err();
    let (_, text) = status(&fx);
    let json_output = stw_in(
        &fx,
        &[
            "status",
            "--root",
            &path_str(&fx.path),
            "--offline",
            "--json",
        ],
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !unreadable {
        eprintln!("directory modes do not prevent reads here: not run");
        return;
    }
    assert!(
        text.contains("the hooks directory is not readable"),
        "{text}"
    );
    assert!(!text.contains("install with"), "{text}");
    let fields = hooks(&serde_json::from_slice(&json_output.stdout).unwrap());
    assert_eq!(
        fields,
        json!({"state": "blocked", "reason": "hooks-dir-unusable", "missing": [POST, REF]})
    );
}

#[test]
fn one_hook_ours_names_only_the_missing_one() {
    let fx = fixture();
    install(&fx);
    std::fs::remove_file(hooks_dir(&fx).join(POST)).unwrap();
    let (_, t) = status(&fx);
    assert!(
        t.contains("    op log hooks: not installed (post-rewrite); install with: stw oplog hooks install\n"),
        "{t}"
    );
    assert_eq!(
        hooks(&status_json(&fx)),
        json!({"state": "missing", "reason": null, "missing": [POST]})
    );
}

#[test]
fn a_foreign_hook_gives_no_install_advice() {
    let fx = fixture();
    std::fs::create_dir_all(hooks_dir(&fx)).unwrap();
    std::fs::write(hooks_dir(&fx).join(REF), "#!/bin/sh\nexit 0\n").unwrap();
    let (code, t) = status(&fx);
    assert_eq!(code, 0, "{t}");
    assert!(
        t.contains("    op log hooks: not active, install is refused here (another hook is in place); see: stw oplog hooks status\n"),
        "{t}"
    );
    assert!(!t.contains("install with"), "{t}");
    assert_eq!(
        hooks(&status_json(&fx)),
        json!({"state": "blocked", "reason": "foreign-hook", "missing": [POST, REF]})
    );
}

#[test]
fn core_hooks_path_gives_no_install_advice_even_with_our_hooks_in_the_git_dir() {
    let fx = fixture();
    install(&fx);
    let cfg = fx.path.join(".git/config");
    let mut c = std::fs::read_to_string(&cfg).unwrap();
    c.push_str("[core]\n\thooksPath = /nonexistent/stw-hooks\n");
    std::fs::write(&cfg, c).unwrap();
    let (code, t) = status(&fx);
    assert_eq!(code, 0, "{t}");
    assert!(
        t.contains("    op log hooks: not active, install is refused here (core.hooksPath is set); see: stw oplog hooks status\n"),
        "{t}"
    );
    assert_eq!(
        hooks(&status_json(&fx)),
        json!({"state": "blocked", "reason": "hooks-path", "missing": []})
    );
}

#[test]
fn a_hooks_directory_that_is_a_link_is_blocked() {
    let fx = fixture();
    let target = fx.path.join("elsewhere");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join(POST), "a preexisting file\n").unwrap();
    std::fs::remove_dir_all(hooks_dir(&fx)).unwrap();
    std::os::unix::fs::symlink(&target, hooks_dir(&fx)).unwrap();
    let (_, t) = status(&fx);
    assert!(
        t.contains("(the hooks directory is a symbolic link); see: stw oplog hooks status\n"),
        "{t}"
    );
    assert_eq!(
        hooks(&status_json(&fx))["reason"],
        json!("hooks-dir-symlink")
    );
}

#[test]
fn the_hint_writes_nothing_and_does_not_change_the_exit_code() {
    let fx = fixture();
    let (clean_code, _) = status(&fx);
    assert_eq!(clean_code, 0);
    assert!(!hooks_dir(&fx).join(POST).exists() && !hooks_dir(&fx).join(REF).exists());
    assert!(!fx.path.join(".git/stw").exists());
    // a repository that needs attention keeps its exit code with the hint shown
    fx.write("untracked.txt", "x\n");
    let (code, t) = status(&fx);
    assert_eq!(code, 0, "{t}");
    assert!(t.contains(MISSING_BOTH), "{t}");
}

#[test]
fn a_repository_that_cannot_be_read_has_no_hint_and_a_null_field() {
    let fx = fixture();
    fx.write(
        ".gitmodules",
        "[submodule \"broken\"]\n\tpath = broken\n\turl = x\n\tignore = all\n",
    );
    fx.write("broken/.git", "gitdir: /nonexistent/stw/gitdir\n");
    let (code, t) = status(&fx);
    assert_eq!(code, 1, "{t}");
    assert_eq!(t.matches("op log hooks").count(), 1, "{t}");
    let v = status_json(&fx);
    let repos = v["data"]["repos"].as_array().unwrap();
    let broken = repos.iter().find(|r| r["name"] == "broken").unwrap();
    assert_eq!(broken["oplog_hooks"], Value::Null);
    assert_eq!(v["schema_version"], json!(5));
}

#[test]
fn the_path_form_carries_the_json_field_and_prints_no_hint_line() {
    let fx = fixture();
    let p = path_str(&fx.path);
    let o = stw_in(&fx, &["status", "--offline", "--json", &p]);
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["schema_version"], json!(5));
    assert_eq!(
        v["data"]["repos"][0]["oplog_hooks"]["state"],
        json!("missing")
    );
    let o = stw_in(&fx, &["status", "--offline", &p]);
    assert!(
        !String::from_utf8_lossy(&o.stdout).contains("op log hooks"),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
}

#[test]
fn the_install_command_under_a_submodule_names_its_repository() {
    let inner = fixture();
    let fx = fixture();
    crate::changes::change::git(
        &fx.path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &path_str(&inner.path),
            "sub",
        ],
    );
    let (code, t) = status(&fx);
    assert_eq!(code, 0, "{t}");
    assert!(t.contains(MISSING_BOTH), "the root needs no --repo: {t}");
    let named = MISSING_BOTH.replace("hooks install\n", "hooks install --repo sub\n");
    assert!(t.contains(&named), "{t}");
    // the printed command installs into the submodule, not into the root
    let o = stw_in(
        &fx,
        &["oplog", "hooks", "install", "--repo", "sub", "--yes"],
    );
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stdout)
    );
    let (_, t) = status(&fx);
    assert_eq!(t.matches("op log hooks").count(), 1, "{t}");
    assert!(t.contains(MISSING_BOTH), "{t}");
}

#[test]
fn a_blocked_hint_under_a_submodule_names_its_repository() {
    let inner = fixture();
    let fx = fixture();
    crate::changes::change::git(
        &fx.path,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &path_str(&inner.path),
            "sub",
        ],
    );
    let hooks = fx.path.join(".git/modules/sub/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join(REF), "#!/bin/sh\nexit 0\n").unwrap();
    let (code, t) = status(&fx);
    assert_eq!(code, 0, "{t}");
    assert!(
        t.contains("(another hook is in place); see: stw oplog hooks status --repo sub\n"),
        "{t}"
    );
}
