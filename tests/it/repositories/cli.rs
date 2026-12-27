//! The `stw` binary: options, JSON envelope, exit codes.
use std::process::{Command, Output};

use crate::common::*;
use serde_json::Value;

fn stw(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_stw"))
        // keep the run independent of the developer's token and workspace
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("STW_ROOT")
        .env("HOME", "/nonexistent")
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .args(args)
        .output()
        .unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// A workspace root with one commit on `main`, tracking `origin/main`.
fn root() -> Fx {
    let fx = Fx::new();
    let c0 = fx.commit(None, &[("a.txt", Some("a\n"))], "c0");
    fx.branch("main", c0);
    fx.remote("main", c0);
    fx.origin_head("main");
    fx.track("main");
    fx.set_head("main");
    fx.checkout_head();
    fx
}

fn json(o: &Output) -> Value {
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", text(&o.stdout)))
}

#[test]
fn json_documents_carry_schema_version_and_command() {
    let fx = root();
    let r = path_str(&fx.path);
    for (args, command) in [
        (
            vec!["status", "--root", &r, "--offline", "--json"],
            "status",
        ),
        (
            vec!["tidy", "plan", "--root", &r, "--offline", "--json"],
            "tidy-plan",
        ),
        (vec!["sync", "--root", &r, "--offline", "--json"], "sync"),
    ] {
        let o = stw(&args);
        assert_eq!(code(&o), 0, "{args:?}: {}", text(&o.stderr));
        let v = json(&o);
        assert_eq!(
            v["schema_version"],
            if command == "status" { 3 } else { 2 },
            "{args:?}"
        );
        assert_eq!(v["command"], command);
        assert_eq!(v["repos"].as_array().unwrap().len(), 1);
    }
}

/// stw executes; it never prints a command for the user to run. A repository that is behind, dirty and has a
/// stale registration for a merged branch would have produced `next:` lines and `next_steps` before.
#[test]
fn no_output_contains_a_command_or_next_steps() {
    let fx = Fx::new();
    let c0 = fx.commit(None, &[("a.txt", Some("a\n"))], "c0");
    let c1 = fx.commit(Some(c0), &[("a.txt", Some("b\n"))], "c1");
    fx.branch("main", c0);
    fx.remote("main", c1);
    fx.origin_head("main");
    fx.track("main");
    fx.set_head("main");
    fx.checkout_head();
    fx.write("untracked.txt", "x\n");
    fx.branch("merged", c0);
    add_worktree(&fx, "gone", "merged", false, false);
    let r = path_str(&fx.path);
    for args in [
        vec!["status", "--root", &r, "--offline"],
        vec!["status", "--root", &r, "--offline", "--json"],
        vec!["tidy", "plan", "--root", &r, "--offline"],
        vec!["tidy", "plan", "--root", &r, "--offline", "--json"],
        vec!["sync", "--root", &r, "--offline"],
        vec!["sync", "--root", &r, "--offline", "--json"],
        vec!["--help"],
        vec!["sync", "--help"],
    ] {
        let o = stw(&args);
        assert_eq!(code(&o), 0, "{args:?}: {}", text(&o.stderr));
        let out = text(&o.stdout);
        // D-20261214-08: stw names its own way back (`undo: stw undo ID`), never a Git command
        for bad in ["next:", "next_steps", "git -C", "undo: git", "suggestion"] {
            assert!(!out.contains(bad), "{args:?} printed {bad:?}: {out}");
        }
    }
}

#[test]
fn help_documents_the_exit_codes_on_every_command() {
    for args in [
        vec!["--help"],
        vec!["status", "--help"],
        vec!["tidy", "--help"],
        vec!["tidy", "plan", "--help"],
        vec!["tidy", "apply", "--help"],
        vec!["tidy", "restore", "--help"],
        vec!["sync", "--help"],
    ] {
        let o = stw(&args);
        assert_eq!(code(&o), 0, "{args:?}");
        let out = text(&o.stdout);
        assert!(out.contains("Exit codes:"), "{args:?}: {out}");
        assert!(out.contains("2  usage error"), "{args:?}: {out}");
    }
}

#[test]
fn usage_errors_exit_2() {
    let fx = root();
    let r = path_str(&fx.path);
    for args in [
        vec![],
        vec!["bogus"],
        vec!["status", "--no-such-flag"],
        vec!["status", "--root"],
        vec!["status", "--depth", "1"],
        vec!["sync", "--root", &r, "--repo", "no-such-repo", "--offline"],
        vec!["status", "--root", "/nonexistent/stw-root"],
    ] {
        let o = stw(&args);
        assert_eq!(code(&o), 2, "{args:?}: {}", text(&o.stderr));
        assert!(o.stdout.is_empty(), "{args:?} printed to stdout");
    }
}

#[test]
fn unknown_repository_lists_the_known_names() {
    let fx = root();
    let o = stw(&["status", "--root", &path_str(&fx.path), "--repo", "nope"]);
    let err = text(&o.stderr);
    assert!(err.contains("unknown repository \"nope\""), "{err}");
    assert!(err.contains("repo"), "known names are listed: {err}");
}

#[test]
fn missing_workspace_says_how_to_fix_it() {
    let dir = crate::common::tempdir();
    let o = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir.path())
        .env_remove("STW_ROOT")
        .env("GIT_CEILING_DIRECTORIES", dir.path().parent().unwrap())
        .args(["status", "--offline"])
        .output()
        .unwrap();
    assert_eq!(code(&o), 2);
    let err = text(&o.stderr);
    assert!(
        err.contains("--root PATH") && err.contains("STW_ROOT"),
        "{err}"
    );
}

#[test]
fn a_repository_that_cannot_be_read_exits_1_in_every_command() {
    let fx = root();
    fx.write(
        ".gitmodules",
        "[submodule \"broken\"]\n\tpath = broken\n\turl = x\n\tignore = all\n",
    );
    fx.write("broken/.git", "gitdir: /nonexistent/stw/gitdir\n");
    let r = path_str(&fx.path);
    for args in [
        vec!["status", "--root", &r, "--offline", "--json"],
        vec!["tidy", "plan", "--root", &r, "--offline", "--json"],
        vec!["sync", "--root", &r, "--offline", "--json"],
    ] {
        let o = stw(&args);
        assert_eq!(code(&o), 1, "{args:?}: {}", text(&o.stderr));
        let v = json(&o);
        let broken = &v["repos"][1];
        assert_eq!(broken["name"], "broken");
        assert!(broken["error"].is_string(), "{args:?}: {broken}");
        assert!(v["repos"][0]["error"].is_null());
    }
}

#[test]
fn repo_filter_selects_by_name() {
    let fx = root();
    fx.write(
        ".gitmodules",
        "[submodule \"broken\"]\n\tpath = broken\n\turl = x\n\tignore = all\n",
    );
    fx.write("broken/.git", "gitdir: /nonexistent/stw/gitdir\n");
    let r = path_str(&fx.path);
    let o = stw(&[
        "status",
        "--root",
        &r,
        "--offline",
        "--json",
        "--repo",
        "repo",
    ]);
    assert_eq!(code(&o), 0);
    assert_eq!(json(&o)["repos"].as_array().unwrap().len(), 1);
}

#[test]
fn json_names_why_pull_requests_were_not_read() {
    let fx = root();
    let o = stw(&["status", "--root", &path_str(&fx.path), "--json"]);
    let v = json(&o);
    assert_eq!(v["github"], false);
    let note = v["github_note"].as_str().unwrap();
    assert!(
        note.contains("GH_TOKEN") && note.contains("--offline"),
        "{note}"
    );
}

fn expected_engine() -> String {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        other => other,
    };
    let version =
        stw::version::format_version(env!("CARGO_PKG_VERSION"), option_env!("STW_BUILD_REV"));
    format!(
        "stw {version} (gitoxide {}, {} {arch})",
        stw::output::GIX_VERSION,
        std::env::consts::OS
    )
}

#[test]
fn version_flag_names_the_build_revision_pinned_gix_and_platform() {
    for flag in ["--version", "-V"] {
        let o = stw(&[flag]);
        assert_eq!(code(&o), 0);
        assert_eq!(
            String::from_utf8(o.stdout).unwrap(),
            format!("{}\n", expected_engine()),
            "{flag}"
        );
    }
}

#[test]
fn engine_has_the_same_version_as_the_flag() {
    assert_eq!(stw::output::engine(), expected_engine());
}

#[test]
fn engine_names_the_pinned_gix_version() {
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    assert!(
        manifest.contains(&format!(
            "gix = {{ version = \"={}\"",
            stw::output::GIX_VERSION
        )),
        "output::GIX_VERSION and the Cargo.toml pin differ"
    );
}

#[test]
fn add_dry_run_checks_and_changes_nothing_and_bad_arguments_exit_2() {
    let fx = root();
    let root_arg = fx.path.to_str().unwrap();
    let o = stw(&[
        "add",
        "--json",
        "--dry-run",
        "--root",
        root_arg,
        "octo/tool",
    ]);
    assert_eq!(code(&o), 0, "{}", text(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["command"], "add");
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["url"], "https://github.com/octo/tool.git");
    assert_eq!(v["path"], "projects/tool");
    assert!(v["commit"].is_null());
    assert!(!fx.exists("projects"), "a dry run creates nothing");
    // the owner of the workspace's GitHub origin is the default
    let o = stw(&["add", "--dry-run", "--root", root_arg, "tool", "libs/tool"]);
    assert_eq!(code(&o), 0, "{}", text(&o.stderr));
    assert!(
        text(&o.stdout).contains("would add test/tool as libs/tool"),
        "{}",
        text(&o.stdout)
    );
    // usage errors: exit 2, nothing done
    for args in [
        vec!["add", "--root", root_arg, "octo/tool", "../x"],
        vec!["add", "--root", root_arg, "octo/tool", "/abs"],
        vec!["add", "--root", root_arg, "octo/tool", ".git"],
        vec!["add", "--root", root_arg, "octo/-x"],
        vec!["add", "--root", root_arg, "a/b/c"],
    ] {
        let o = stw(&args);
        assert_eq!(code(&o), 2, "{args:?}: {}", text(&o.stderr));
    }
    // a refused workspace state is exit 1
    fx.write("projects/tool/f", "x");
    let o = stw(&["add", "--dry-run", "--root", root_arg, "octo/tool"]);
    assert_eq!(code(&o), 1, "{}", text(&o.stderr));
}

#[test]
fn add_prefers_the_repository_of_the_current_directory_over_stw_root() {
    // a repository without .gitmodules, and another one named by STW_ROOT
    let here = root();
    let other = root();
    let o = Command::new(env!("CARGO_BIN_EXE_stw"))
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env("STW_ROOT", &other.path)
        .env("HOME", "/nonexistent")
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .current_dir(&here.path)
        .args(["add", "--json", "--dry-run", "octo/tool"])
        .output()
        .unwrap();
    assert_eq!(code(&o), 0, "{}", text(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let got = std::fs::canonicalize(v["root"].as_str().unwrap()).unwrap();
    assert_eq!(got, std::fs::canonicalize(&here.path).unwrap());
    // without any repository around, STW_ROOT is used
    let nowhere = scratch();
    let o = Command::new(env!("CARGO_BIN_EXE_stw"))
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env("STW_ROOT", &other.path)
        .env("HOME", "/nonexistent")
        .env("GIT_CEILING_DIRECTORIES", nowhere.path().parent().unwrap())
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .current_dir(nowhere.path())
        .args(["add", "--json", "--dry-run", "octo/tool"])
        .output()
        .unwrap();
    assert_eq!(code(&o), 0, "{}", text(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let got = std::fs::canonicalize(v["root"].as_str().unwrap()).unwrap();
    assert_eq!(got, std::fs::canonicalize(&other.path).unwrap());
}

#[test]
fn add_dry_run_text_names_the_root() {
    let fx = root();
    let o = stw(&[
        "add",
        "--dry-run",
        "--root",
        fx.path.to_str().unwrap(),
        "octo/tool",
    ]);
    assert_eq!(code(&o), 0, "{}", text(&o.stderr));
    let root = std::fs::canonicalize(&fx.path).unwrap();
    assert!(
        text(&o.stdout).contains(&format!("in {}", root.display())),
        "{}",
        text(&o.stdout)
    );
}

#[test]
fn add_run_inside_a_submodule_binds_into_the_superproject() {
    let sup = root();
    sup.write(
        ".gitmodules",
        "[submodule \"sub\"]\n\tpath = projects/sub\n\turl = https://github.com/test/sub.git\n",
    );
    sup.stage(".gitmodules");
    std::fs::create_dir_all(sup.path.join("projects/sub")).unwrap();
    gix::init(sup.path.join("projects/sub")).unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_stw"))
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("STW_ROOT")
        .env("HOME", "/nonexistent")
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .current_dir(sup.path.join("projects/sub"))
        .args(["add", "--json", "--dry-run", "octo/tool"])
        .output()
        .unwrap();
    assert_eq!(code(&o), 0, "{}", text(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let got = std::fs::canonicalize(v["root"].as_str().unwrap()).unwrap();
    assert_eq!(got, std::fs::canonicalize(&sup.path).unwrap());
}
