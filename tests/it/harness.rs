//! The test harness hands children a clean claim identity, whatever the calling shell exports.
use crate::common::{FixtureCommand as _, Fx};

#[test]
fn children_of_a_fixture_do_not_see_the_ambient_agent_and_model() {
    let _fx = Fx::new();
    for name in ["STW_AGENT", "STW_ACTOR", "STW_MODEL"] {
        let out = std::process::Command::new("sh")
            .args(["-c", &format!("printf %s \"${{{name}-unset}}\"")])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            "unset",
            "{name} leaked"
        );
    }
}

fn ceiling_parts() -> Vec<std::path::PathBuf> {
    std::env::split_paths(&std::env::var_os("GIT_CEILING_DIRECTORIES").expect("ceiling set"))
        .collect()
}

#[test]
fn children_of_a_fixture_get_the_temp_base_as_a_git_ceiling() {
    let _fx = Fx::new();
    let base = std::env::temp_dir();
    let parts = ceiling_parts();
    assert!(parts.contains(&base), "{parts:?}");
    assert!(
        parts.contains(&std::fs::canonicalize(&base).unwrap()),
        "{parts:?}"
    );
    let out = std::process::Command::new("sh")
        .args(["-c", "printf %s \"$GIT_CEILING_DIRECTORIES\""])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        std::env::var("GIT_CEILING_DIRECTORIES").unwrap()
    );
    let mut cleared = std::process::Command::new("sh");
    cleared
        .args(["-c", "printf %s \"$GIT_CEILING_DIRECTORIES\""])
        .fixture_env_clear();
    let out = cleared.output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        std::env::var("GIT_CEILING_DIRECTORIES").unwrap()
    );
}

#[test]
fn a_symlinked_base_and_the_existing_entries_stay_in_the_ceiling() {
    let t = crate::common::tempdir();
    let real = t.path().join("real");
    std::fs::create_dir(&real).unwrap();
    let link = t.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let canon = std::fs::canonicalize(&real).unwrap();
    let value = crate::common::ceiling_value(&[link.clone()], Some("/keep:/also".into()));
    let parts: Vec<_> = std::env::split_paths(&value).collect();
    assert_eq!(
        parts,
        [link, canon, "/keep".into(), "/also".into()],
        "{parts:?}"
    );
}

/// The failure this guards: a temp dir without its own `.git` inside a repository (for example `TMPDIR` below a
/// workspace) made `stw change start` write a change, a ref and a worktree into that outer repository.
#[test]
fn a_temp_dir_without_git_does_not_find_the_repository_around_the_temp_base() {
    use super::changes::change::fixture;
    let outer = fixture();
    let base = outer.path.join("tmp");
    let dir = base.join("x");
    std::fs::create_dir_all(&dir).unwrap();
    let run = |ceiling: Option<std::ffi::OsString>| {
        let mut c = std::process::Command::new(env!("CARGO_BIN_EXE_stw"));
        c.current_dir(&dir)
            .env("STW_ACTOR", "harness")
            .env_remove("GIT_CEILING_DIRECTORIES")
            .stdin(std::process::Stdio::null())
            .args(["change", "start", "--name", "work", "--dry-run", "--json"]);
        if let Some(c2) = ceiling {
            c.env("GIT_CEILING_DIRECTORIES", c2);
        }
        c.output().unwrap()
    };
    // without the ceiling the outer repository is found: the control for the assertion below
    let open = run(None);
    assert_eq!(open.status.code(), Some(0), "{open:?}");
    let out = run(Some(crate::common::ceiling_value(&[base.clone()], None)));
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("not-a-repository"),
        "{out:?}"
    );
    // the same through git itself
    let git = |ceiling: Option<std::ffi::OsString>| {
        let mut c = std::process::Command::new("git");
        c.current_dir(&dir)
            .env_remove("GIT_CEILING_DIRECTORIES")
            .args(["rev-parse", "--git-dir"]);
        if let Some(c2) = ceiling {
            c.env("GIT_CEILING_DIRECTORIES", c2);
        }
        c.output().unwrap().status.success()
    };
    assert!(git(None));
    assert!(!git(Some(crate::common::ceiling_value(&[base], None))));
}

/// Nothing a test starts sees the Git config of the caller: a HOME whose config signs with a program of its own must
/// stay unused, also by a `git` started directly.
#[test]
fn no_test_signs_with_the_config_of_the_caller() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    if std::env::var_os("STW_TEST_GUARD_CHILD").is_some() {
        let fx = crate::changes::change::fixture();
        let (id, ws) = crate::changes::change::start(&fx.path);
        std::fs::write(ws.join("b"), "b\n").unwrap();
        for args in [&["add", "-A"][..], &["commit", "-qm", "direct"]] {
            let out = Command::new("git")
                .current_dir(&ws)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        }
        crate::changes::change::json(&fx.path, &["save", &id], 0);
        return;
    }
    let caller = crate::common::tempdir();
    let mark_of_signer = caller.path().join("signed");
    let program = caller.path().join("signer");
    std::fs::write(
        &program,
        format!("#!/bin/sh\ntouch '{}'\nexit 1\n", mark_of_signer.display()),
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = format!(
        "[commit]\n\tgpgsign = true\n[gpg]\n\tprogram = {}\n",
        program.display()
    );
    std::fs::write(caller.path().join(".gitconfig"), &config).unwrap();
    std::fs::create_dir_all(caller.path().join(".config/git")).unwrap();
    std::fs::write(caller.path().join(".config/git/config"), &config).unwrap();
    // the caller's environment may carry the mark: not set, any value, and the marker of a real run
    let real = std::env::var_os(crate::common::isolate::MARK).unwrap();
    for mark in [None, Some("1".into()), Some(real)] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "harness::no_test_signs_with_the_config_of_the_caller",
                "--nocapture",
            ])
            .env_remove(crate::common::isolate::MARK)
            .env("STW_TEST_GUARD_CHILD", "1")
            .env("HOME", caller.path())
            .env("XDG_CONFIG_HOME", caller.path().join(".config"))
            .env("GIT_CONFIG_GLOBAL", caller.path().join(".gitconfig"));
        if let Some(mark) = &mark {
            child.env(crate::common::isolate::MARK, mark);
        }
        let out = child.output().unwrap();
        assert!(
            out.status.success() && !mark_of_signer.exists(),
            "{mark:?}: {out:?}"
        );
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("1 passed"),
            "{out:?}"
        );
    }
}

/// A test process that was killed leaves its HOME behind; the next run removes it, and nothing else.
#[test]
fn a_run_removes_the_homes_that_killed_runs_left() {
    use std::process::Command;
    if std::env::var_os("STW_TEST_LEFT_CHILD").is_some() {
        return;
    }
    let base = crate::common::tempdir();
    let mut ended = Command::new("true").spawn().unwrap();
    let gone = ended.id();
    ended.wait().unwrap();
    let home = |name: String, marked: bool| {
        let dir = base.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        if marked {
            std::fs::write(dir.join(".stw-test-isolated"), "").unwrap();
        }
        dir
    };
    let left = home(format!("stw-test-home-{gone}-0"), true);
    let unmarked = home(format!("stw-test-home-{gone}-1"), false);
    let running = home(format!("stw-test-home-{}-7", std::process::id()), true);
    let other = home(format!("somebody-{gone}-0"), true);
    let link = base.path().join(format!("stw-test-home-{gone}-2"));
    std::os::unix::fs::symlink(&other, &link).unwrap();
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "harness::a_run_removes_the_homes_that_killed_runs_left",
        ])
        .env_remove(crate::common::isolate::MARK)
        .env("STW_TEST_LEFT_CHILD", "1")
        .env("TMPDIR", base.path())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!left.exists());
    assert!(unmarked.exists() && running.exists() && other.exists());
    assert!(link.symlink_metadata().is_ok());
}
