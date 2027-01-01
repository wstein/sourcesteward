//! Regression fixtures use only the integration test binary and private local bare remotes.
use super::*;

impl Fixture {
    fn send_tip(&self) {
        self.w.git(
            &self.w.p("seed"),
            &[
                "push",
                "-q",
                self.w.p("origin.git").to_str().unwrap(),
                "HEAD:main",
            ],
        );
    }

    fn command(&self, command: &str) -> Command {
        assert!(self.local.starts_with(&self.w.base));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
        cmd.fixture_env_clear()
            .env("STW_ACTOR", "stream-test")
            .env("HOME", &self.w.home)
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CEILING_DIRECTORIES", &self.w.base)
            .env("STW_TEST_JOURNAL_NO_FSYNC", "1")
            .current_dir(&self.local)
            .arg(command);
        if command == "sync" {
            cmd.args(["--root", self.local.to_str().unwrap(), "--json"]);
        }
        cmd
    }
    fn refuse(&self, command: &str) -> String {
        let out = self.command(command).output().unwrap();
        assert!(!out.status.success(), "{out:?}");
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    }
}

fn backup_checkout(f: &Fixture) -> PathBuf {
    let backup = f.w.p("backup");
    let output = Command::new("cp")
        .fixture_env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .args(["-a"])
        .arg(&f.local)
        .arg(&backup)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    backup
}

#[test]
fn intent_from_stw_add_survives_both_entry_points() {
    for command in ["pull", "sync"] {
        for (mine, theirs) in [
            ("new", "new"),
            ("sub/new", "sub/new"),
            ("folder/own", "folder"),
            ("plain", "plain/incoming"),
        ] {
            let f = Fixture::new();
            for (root, file, text) in [(&f.local, mine, "own"), (&f.w.p("seed"), theirs, "remote")]
            {
                let path = root.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, text).unwrap();
            }
            let added = f.invoke(&f.local, &["add", mine]);
            assert!(added.status.success(), "{added:?}");
            let index = f.w.git(&f.local, &["ls-files", "--stage", "--debug"]);
            let seed = f.w.p("seed");
            f.w.git(&seed, &["add", theirs]);
            f.w.git(&seed, &["commit", "-qm", "incoming"]);
            f.send_tip();
            let refusal = f.refuse(command);
            assert!(refusal.contains(mine), "{command}, {mine}: {refusal}");
            assert_eq!(f.head(), f.old);
            assert_eq!(std::fs::read_to_string(f.local.join(mine)).unwrap(), "own");
            assert_eq!(
                f.w.git(&f.local, &["ls-files", "--stage", "--debug"]),
                index
            );
            assert_eq!(
                std::fs::read_to_string(f.local.join("file")).unwrap(),
                "before\n"
            );
        }
    }
}

fn superproject() -> Fixture {
    let f = Fixture::new();
    let seed = f.w.p("seed");
    f.w.git(
        &f.w.base,
        &["clone", "-q", "--bare", "origin.git", "child.git"],
    );
    f.w.git(
        &seed,
        &[
            "submodule",
            "add",
            "-q",
            f.w.p("child.git").to_str().unwrap(),
            "child",
        ],
    );
    f.w.git(&seed.join("child"), &["checkout", "--detach", &f.old]);
    f.w.git(&seed, &["add", "child"]);
    f.w.commit(&seed, "super", "first");
    f.send_tip();
    f.w.git(&f.local, &["fetch", "-q", "origin"]);
    f.w.git(&f.local, &["merge", "--ff-only", "origin/main"]);
    f.w.git(&f.local, &["submodule", "update", "--init"]);
    f
}

#[test]
fn an_upstream_removal_never_unlinks_a_submodule_directory() {
    for command in ["pull", "sync"] {
        let f = superproject();
        let seed = f.w.p("seed");
        let child = f.local.join("child");
        std::fs::write(child.join("artifact"), "mine").unwrap();
        f.w.git(&seed, &["rm", "-q", "child"]);
        let next = f.w.commit(&seed, "super", "removed");
        f.send_tip();
        let out = f.command(command).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(f.head(), next);
        assert!(child.join(".git").exists());
        assert_eq!(
            std::fs::read_to_string(child.join("artifact")).unwrap(),
            "mine"
        );
        assert_eq!(f.w.git(&child, &["rev-parse", "HEAD"]), f.old);
        assert_eq!(f.w.git(&f.local, &["ls-files", "--stage", "child"]), "");
        assert_eq!(f.w.git(&f.local, &["diff", "--name-only"]), "");
    }
}

fn advance_pin(f: &Fixture) -> String {
    let seed = f.w.p("seed");
    f.w.git(&seed.join("child"), &["checkout", "--detach", &f.tip]);
    f.w.git(&seed, &["add", "child"]);
    let next = f.w.commit(&seed, "super", "raised");
    f.send_tip();
    next
}

#[test]
fn the_superproject_can_catch_up_after_recursive_pull_advanced_the_child() {
    for command in ["pull", "sync"] {
        let f = superproject();
        let child = f.local.join("child");
        f.w.git(&child, &["checkout", "-B", "main", &f.old]);
        f.w.git(&child, &["branch", "--set-upstream-to", "origin/main"]);
        f.pull(&["--recursive"], true);
        assert_eq!(f.w.git(&child, &["rev-parse", "HEAD"]), f.tip);
        let next = advance_pin(&f);
        let out = f.command(command).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(f.head(), next);
        assert_eq!(f.w.git(&child, &["rev-parse", "HEAD"]), f.tip);
        assert_eq!(f.w.git(&f.local, &["status", "--porcelain"]), "");
    }
}

#[test]
fn a_local_detached_record_above_the_pin_is_ahead() {
    let f = superproject();
    let child = f.local.join("child");
    let own = f.w.commit(&child, "own", "saved");
    let result = f.invoke(&child, &["pull"]);
    assert!(result.status.success(), "{result:?}");
    assert!(
        String::from_utf8_lossy(&result.stdout).contains("ahead of the recorded"),
        "{result:?}"
    );
    assert_eq!(f.w.git(&child, &["rev-parse", "HEAD"]), own);
}

#[test]
fn undo_moves_the_stream_and_checkout_back_without_changing_the_remote() {
    let f = Fixture::new();
    let report = f.pull(&[], true);
    assert!(report.contains("stw undo pull-"), "{report}");
    let out = f.invoke(&f.local, &["undo"]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(f.head(), f.old);
    assert_eq!(
        std::fs::read_to_string(f.local.join("file")).unwrap(),
        "before\n"
    );
    assert_eq!(f.w.git(&f.w.p("origin.git"), &["rev-parse", "main"]), f.tip);
    assert_eq!(f.w.git(&f.local, &["rev-parse", "origin/main"]), f.tip);
}

#[test]
fn the_plan_discloses_unknowns_and_lock_diagnostics_name_the_actual_path() {
    let f = Fixture::new();
    let plan = f.pull(&["--dry-run"], true);
    assert!(
        plan.contains("local edits") && plan.contains("divergence"),
        "{plan}"
    );
    for rel in ["index.lock", "packed-refs.lock"] {
        let lock = f.local.join(".git").join(rel);
        std::fs::write(&lock, "busy").unwrap();
        let msg = f.pull(&[], false);
        assert!(
            msg.contains(lock.to_str().unwrap()) && msg.contains("still be running"),
            "{msg}"
        );
        assert!(!msg.contains("manual deletion"));
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), "busy");
        std::fs::remove_file(lock).unwrap();
    }
}

#[test]
fn a_kill_during_update_never_turns_a_mixed_checkout_into_apparent_success() {
    for command in ["pull", "sync"] {
        for step in [
            "ff-index-locked",
            "ff-prepared",
            "ff-after-ref",
            "ff-before-checkout",
            "ff-removed-file",
            "ff-removed-dir",
            "ff-after-mkdir",
            "ff-index-written",
            "ff-before-complete",
            "ff-after-checkout",
            "ff-before-index",
            "ff-after-index",
        ] {
            let f = Fixture::new();
            let seed = f.w.p("seed");
            std::fs::create_dir(seed.join("gone")).unwrap();
            f.w.commit(&seed, "gone/lost", "delete me");
            std::fs::write(seed.join("own-modified"), b"baseline\n").unwrap();
            std::fs::write(seed.join("own-staged"), b"baseline\n").unwrap();
            f.w.git(&seed, &["add", "own-modified", "own-staged"]);
            f.w.git(&seed, &["commit", "-qm", "independent files"]);
            f.send_tip();
            f.w.git(&f.local, &["fetch", "origin"]);
            f.w.git(&f.local, &["merge", "--ff-only", "origin/main"]);
            std::fs::write(f.local.join("own-modified"), b"unstaged work\n").unwrap();
            std::fs::write(f.local.join("own-staged"), b"staged work\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(
                    f.local.join("own-staged"),
                    std::fs::Permissions::from_mode(0o755),
                )
                .unwrap();
            }
            f.w.git(&f.local, &["add", "own-staged"]);
            std::fs::write(f.local.join("own-untracked"), b"untracked work\n").unwrap();
            let staged = f.w.git(&f.local, &["ls-files", "--stage", "own-staged"]);
            #[cfg(unix)]
            assert!(staged.starts_with("100755 "), "{staged}");
            let old = f.head();
            f.w.git(&seed, &["rm", "gone/lost"]);
            f.w.git(
                &seed,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("160000,{},empty", f.old),
                ],
            );
            let tip = f.w.commit(&seed, "file", "incoming");
            f.send_tip();
            let killed = f
                .command(command)
                .env("STW_UNDO_KILL_AT", step)
                .output()
                .unwrap();
            assert!(
                killed.status.code().is_none(),
                "{command} {step}: {killed:?}"
            );
            let early = matches!(step, "ff-index-locked" | "ff-prepared");
            assert_eq!(f.head(), if early { old.clone() } else { tip.clone() });
            if step != "ff-index-locked" {
                let refs = f.w.git(
                    &f.local,
                    &["for-each-ref", "--format=%(objectname)", "refs/stw/"],
                );
                assert!(
                    refs.lines().any(|id| id == old.as_str()),
                    "{command} {step}: {refs}"
                );
            }
            assert_eq!(f.w.git(&f.w.p("origin.git"), &["rev-parse", "main"]), tip);
            assert_eq!(
                f.w.git(&f.local, &["ls-files", "--stage", "own-staged"]),
                staged
            );
            assert_eq!(
                std::fs::read(f.local.join("own-modified")).unwrap(),
                b"unstaged work\n"
            );
            assert_eq!(
                std::fs::read(f.local.join("own-staged")).unwrap(),
                b"staged work\n"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                assert_eq!(
                    std::fs::metadata(f.local.join("own-staged"))
                        .unwrap()
                        .mode()
                        & 0o777,
                    0o755
                );
            }
            assert_eq!(
                std::fs::read(f.local.join("own-untracked")).unwrap(),
                b"untracked work\n"
            );
            if !early {
                let incoming = f.w.git(
                    &f.local,
                    &["diff", "--name-only", "--no-renames", &old, "HEAD"],
                );
                assert!(incoming.lines().any(|name| name == "file"), "{incoming}");
            }
            std::fs::write(f.local.join("file"), "my later change").unwrap();
            let index = std::fs::read(f.local.join(".git/index")).unwrap();
            let backup = backup_checkout(&f);
            assert_eq!(std::fs::read(backup.join(".git/index")).unwrap(), index);
            assert_eq!(
                std::fs::read(backup.join("file")).unwrap(),
                b"my later change"
            );
            assert_eq!(
                std::fs::read(backup.join("own-untracked")).unwrap(),
                b"untracked work\n"
            );
            let retry = f.refuse(command);
            assert!(
                retry.contains("interrupted") && retry.contains("backup"),
                "{retry}"
            );
            assert_eq!(f.head(), if early { old } else { tip.clone() });
            assert_eq!(std::fs::read(f.local.join(".git/index")).unwrap(), index);
            assert_eq!(
                std::fs::read_to_string(f.local.join("file")).unwrap(),
                "my later change"
            );
            let lock = f.local.join(".git/index.lock");
            if lock.exists() {
                std::fs::rename(&lock, f.local.join(".git/saved-lock")).unwrap();
                let reason = f.refuse(command);
                assert!(early || reason.contains("interrupted"), "{step}: {reason}");
            }
            assert_eq!(
                std::fs::read_to_string(f.local.join("file")).unwrap(),
                "my later change"
            );
            // The test owns the fixture and has verified both versions.
            std::fs::rename(f.local.join("file"), f.local.join("saved-edit")).unwrap();
            f.w.git(
                &f.local,
                &[
                    "restore",
                    "--source=HEAD",
                    "--staged",
                    "--worktree",
                    "--",
                    "file",
                ],
            );
            if !early {
                f.w.git(
                    &f.local,
                    &[
                        "restore",
                        "--source=HEAD",
                        "--staged",
                        "--worktree",
                        "--",
                        "empty",
                    ],
                );
                f.w.git(
                    &f.local,
                    &[
                        "rm",
                        "--cached",
                        "-f",
                        "--ignore-unmatch",
                        "--",
                        "gone/lost",
                    ],
                );
                let deleted = f.local.join("gone/lost");
                if deleted.exists() {
                    assert_eq!(std::fs::read(&deleted).unwrap(), b"delete me");
                    std::fs::rename(deleted, f.local.join("saved-deleted")).unwrap();
                }
            }
            let out = f.command(command).output().unwrap();
            assert!(out.status.success(), "{step}: {out:?}");
            assert_eq!(f.head(), tip);
            assert_eq!(
                std::fs::read_to_string(f.local.join("saved-edit")).unwrap(),
                "my later change"
            );
            assert_eq!(
                f.w.git(&f.local, &["ls-files", "--stage", "own-staged"]),
                staged
            );
            assert_eq!(
                std::fs::read(f.local.join("own-modified")).unwrap(),
                b"unstaged work\n"
            );
            assert_eq!(
                std::fs::read(f.local.join("own-staged")).unwrap(),
                b"staged work\n"
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                assert_eq!(
                    std::fs::metadata(f.local.join("own-staged"))
                        .unwrap()
                        .mode()
                        & 0o777,
                    0o755
                );
            }
            assert_eq!(
                std::fs::read(f.local.join("own-untracked")).unwrap(),
                b"untracked work\n"
            );
        }
    }
}

#[test]
fn a_staged_gitlink_is_never_replaced_even_if_the_child_itself_is_clean() {
    let f = superproject();
    let previous = f.head();
    advance_pin(&f);
    f.w.git(
        &f.local,
        &[
            "update-index",
            "--cacheinfo",
            &format!("160000,{previous},child"),
        ],
    );
    let staged = f.w.git(&f.local, &["ls-files", "--stage", "child"]);
    let refused = f.refuse("pull");
    assert!(refused.contains("child"), "{refused}");
    assert_eq!(f.head(), previous);
    assert_eq!(f.w.git(&f.local, &["ls-files", "--stage", "child"]), staged);
    assert_eq!(
        f.w.git(&f.local.join("child"), &["rev-parse", "HEAD"]),
        f.old
    );
}

#[test]
fn an_interrupted_move_follows_the_checkout_and_clean_recovery_is_final() {
    for command in ["pull", "sync"] {
        for step in ["ff-after-ref", "ff-before-complete"] {
            let mut f = Fixture::new();
            let seed = f.w.p("seed");
            f.w.commit(&seed, "unrelated", "before");
            f.send_tip();
            f.w.git(&f.local, &["fetch", "origin"]);
            f.w.git(&f.local, &["merge", "--ff-only", "origin/main"]);
            f.w.commit(&seed, "file", "incoming");
            f.send_tip();
            let killed = f
                .command(command)
                .env("STW_UNDO_KILL_AT", step)
                .output()
                .unwrap();
            assert!(killed.status.code().is_none());
            let moved = f.w.p("renamed");
            std::fs::rename(&f.local, &moved).unwrap();
            f.local = moved;
            std::fs::write(f.local.join("unrelated"), "edit").unwrap();
            if step == "ff-after-ref" {
                std::fs::rename(
                    f.local.join(".git/index.lock"),
                    f.local.join(".git/saved-lock"),
                )
                .unwrap();
                let why = f.refuse(command);
                assert!(
                    why.contains("interrupted")
                        && why.contains("git --literal-pathspecs restore")
                        && why.contains("file")
                        && !why.contains("unrelated"),
                    "{why}"
                );
                f.w.git(
                    &f.local,
                    &[
                        "restore",
                        "--source=HEAD",
                        "--staged",
                        "--worktree",
                        "--",
                        "file",
                    ],
                );
            }
            {
                let out = f.command(command).output().unwrap();
                assert!(out.status.success(), "{out:?}");
                std::fs::write(f.local.join("file"), "mine").unwrap();
                let next = f.w.commit(&f.w.p("seed"), "independent", "next");
                f.send_tip();
                let out = f.command(command).output().unwrap();
                assert!(out.status.success(), "{out:?}");
                assert_eq!(f.head(), next);
                assert_eq!(
                    std::fs::read_to_string(f.local.join("file")).unwrap(),
                    "mine"
                );
                assert_eq!(
                    std::fs::read_to_string(f.local.join("unrelated")).unwrap(),
                    "edit"
                );
            }
        }
    }
}

#[test]
fn the_printed_undo_works_in_a_detached_child() {
    let f = superproject();
    let child = f.local.join("child");
    advance_pin(&f);
    let text = f.pull(&["--recursive"], true);
    assert!(
        text.contains("stw undo -C") && text.contains("child"),
        "{text}"
    );
    assert_eq!(f.w.git(&child, &["rev-parse", "HEAD"]), f.tip);
    let undo = f.invoke(&child, &["undo"]);
    assert!(undo.status.success(), "{undo:?}");
    assert_eq!(f.w.git(&child, &["rev-parse", "HEAD"]), f.old);
}

#[test]
fn a_long_interrupted_path_list_keeps_the_complete_recovery_advice() {
    let f = Fixture::new();
    let seed = f.w.p("seed");
    for i in 0..32 {
        std::fs::write(
            seed.join(format!("incoming-file-with-long-name-{i:02}")),
            b"old\n",
        )
        .unwrap();
    }
    f.w.git(&seed, &["add", "."]);
    f.w.git(&seed, &["commit", "-qm", "many files"]);
    f.send_tip();
    f.w.git(&f.local, &["fetch", "origin"]);
    f.w.git(&f.local, &["merge", "--ff-only", "origin/main"]);
    for i in 0..32 {
        std::fs::write(
            seed.join(format!("incoming-file-with-long-name-{i:02}")),
            b"new\n",
        )
        .unwrap();
    }
    f.w.git(&seed, &["add", "."]);
    f.w.git(&seed, &["commit", "-qm", "update files"]);
    f.send_tip();
    let killed = f
        .command("pull")
        .env("STW_UNDO_KILL_AT", "ff-after-ref")
        .output()
        .unwrap();
    assert!(killed.status.code().is_none(), "{killed:?}");
    let lock = f.local.join(".git/index.lock");
    assert!(lock.exists());
    std::fs::rename(&lock, f.local.join(".git/saved-lock")).unwrap();
    f.w.git(&f.local, &["reset", "-q"]);
    let index = std::fs::read(f.local.join(".git/index")).unwrap();
    let message = f.refuse("pull");
    assert!(message.contains("HEAD moved"), "{message}");
    let paths = message
        .split_once("differ at ")
        .and_then(|(_, tail)| tail.split_once(". Keep"))
        .map(|(paths, _)| paths)
        .expect(&message);
    assert!(
        paths.chars().count() <= 512 && (paths.contains('…') || paths.contains("...")),
        "{paths}"
    );
    assert!(
        message.contains("git --literal-pathspecs restore --source=HEAD --staged --worktree"),
        "{message}"
    );
    assert!(
        message.contains("only") || message.contains("Only"),
        "{message}"
    );
    assert_eq!(std::fs::read(f.local.join(".git/index")).unwrap(), index);
    assert_eq!(
        std::fs::read(f.local.join("incoming-file-with-long-name-00")).unwrap(),
        b"old\n"
    );
}

#[test]
fn a_kill_after_completion_keeps_independent_edits_and_retries() {
    for command in ["pull", "sync"] {
        let f = Fixture::new();
        let seed = f.w.p("seed");
        std::fs::write(seed.join("own-modified"), b"baseline\n").unwrap();
        std::fs::write(seed.join("own-staged"), b"baseline\n").unwrap();
        f.w.git(&seed, &["add", "own-modified", "own-staged"]);
        f.w.git(&seed, &["commit", "-qm", "independent files"]);
        f.send_tip();
        f.w.git(&f.local, &["fetch", "origin"]);
        f.w.git(&f.local, &["merge", "--ff-only", "origin/main"]);
        let old = f.head();
        std::fs::write(f.local.join("own-modified"), b"unstaged work\n").unwrap();
        std::fs::write(f.local.join("own-staged"), b"staged work\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                f.local.join("own-staged"),
                std::fs::Permissions::from_mode(0o755),
            )
            .unwrap();
        }
        f.w.git(&f.local, &["add", "own-staged"]);
        std::fs::write(f.local.join("own-untracked"), b"untracked work\n").unwrap();
        let staged = f.w.git(&f.local, &["ls-files", "--stage", "own-staged"]);
        #[cfg(unix)]
        assert!(staged.starts_with("100755 "), "{staged}");
        let tip = f.w.commit(&seed, "file", "final\n");
        f.send_tip();
        let killed = f
            .command(command)
            .env("STW_UNDO_KILL_AT", "ff-complete")
            .output()
            .unwrap();
        assert!(killed.status.code().is_none(), "{command}: {killed:?}");
        assert_eq!(f.head(), tip);
        let refs = f.w.git(
            &f.local,
            &["for-each-ref", "--format=%(objectname)", "refs/stw/"],
        );
        assert!(
            refs.lines().any(|id| id == old.as_str()),
            "{command}: {refs}"
        );
        assert!(!f.local.join(".git/index.lock").exists());
        assert_eq!(
            f.w.git(&f.local, &["ls-files", "--stage", "own-staged"]),
            staged
        );
        assert_eq!(
            std::fs::read(f.local.join("own-modified")).unwrap(),
            b"unstaged work\n"
        );
        assert_eq!(
            std::fs::read(f.local.join("own-staged")).unwrap(),
            b"staged work\n"
        );
        assert_eq!(
            std::fs::read(f.local.join("own-untracked")).unwrap(),
            b"untracked work\n"
        );
        let retry = f.command(command).output().unwrap();
        assert!(retry.status.success(), "{command}: {retry:?}");
        assert_eq!(
            f.w.git(&f.local, &["ls-files", "--stage", "own-staged"]),
            staged
        );
        assert_eq!(
            std::fs::read(f.local.join("own-modified")).unwrap(),
            b"unstaged work\n"
        );
        assert_eq!(
            std::fs::read(f.local.join("own-staged")).unwrap(),
            b"staged work\n"
        );
        assert_eq!(
            std::fs::read(f.local.join("own-untracked")).unwrap(),
            b"untracked work\n"
        );
    }
}

/// The verified incoming path is a literal filename, not a Git pathspec pattern.
fn interrupted_pathspec(command: &str, deleted: bool) {
    let f = Fixture::new();
    let seed = f.w.p("seed");
    for name in ["invoice[1].txt", "invoice1.txt"] {
        std::fs::write(seed.join(name), b"base\n").unwrap();
    }
    f.w.git(
        &seed,
        &[
            "--literal-pathspecs",
            "add",
            "--",
            "invoice[1].txt",
            "invoice1.txt",
        ],
    );
    f.w.git(&seed, &["commit", "-qm", "both files"]);
    f.send_tip();
    f.w.git(&f.local, &["fetch", "-q", "origin"]);
    f.w.git(&f.local, &["merge", "--ff-only", "origin/main"]);
    std::fs::write(f.local.join("invoice1.txt"), b"staged own work\n").unwrap();
    f.w.git(&f.local, &["add", "--", "invoice1.txt"]);
    std::fs::write(f.local.join("invoice1.txt"), b"unstaged own work\n").unwrap();
    let staged = f.w.git(&f.local, &["show", ":invoice1.txt"]);
    if deleted {
        f.w.git(
            &seed,
            &["--literal-pathspecs", "rm", "--", "invoice[1].txt"],
        );
        f.w.git(&seed, &["commit", "-qm", "remove target"]);
    } else {
        std::fs::write(seed.join("invoice[1].txt"), b"incoming\n").unwrap();
        f.w.git(
            &seed,
            &["--literal-pathspecs", "add", "--", "invoice[1].txt"],
        );
        f.w.git(&seed, &["commit", "-qm", "change target"]);
    }
    f.send_tip();
    let killed = f
        .command(command)
        .env("STW_UNDO_KILL_AT", "ff-after-ref")
        .output()
        .unwrap();
    assert!(killed.status.code().is_none(), "{command}: {killed:?}");
    let lock = f.local.join(".git/index.lock");
    if lock.exists() {
        std::fs::rename(&lock, f.local.join(".git/saved-lock")).unwrap();
    }
    let retry = f.refuse(command);
    assert!(retry.contains("git --literal-pathspecs restore"), "{retry}");
    let guide = include_str!("../../../../docs/status-and-sync.md");
    let run_recipe = |recipe: &str| {
        assert!(recipe.contains("'PATH'"), "{recipe}");
        let recipe = recipe.replace("'PATH'", "'invoice[1].txt'");
        let output = Command::new("sh")
            .fixture_env_clear()
            .env("HOME", &f.w.home)
            .env("PATH", std::env::var_os("PATH").unwrap())
            .current_dir(&f.local)
            .args(["-c", &recipe])
            .output()
            .unwrap();
        assert!(output.status.success(), "{recipe}: {output:?}");
    };
    if deleted {
        let recipe = guide
            .split('`')
            .find(|text| text.starts_with("git --literal-pathspecs rm --cached"))
            .expect(guide);
        run_recipe(recipe);
        assert!(f
            .w
            .git(
                &f.local,
                &["--literal-pathspecs", "ls-files", "--", "invoice[1].txt"]
            )
            .is_empty());
    } else {
        let recipe = retry
            .split_once("run git --literal-pathspecs restore")
            .and_then(|(_, tail)| tail.split_once(" with its shell-quoted path"))
            .map(|(tail, _)| format!("git --literal-pathspecs restore{tail}"))
            .expect(&retry);
        assert!(guide.contains(&recipe), "{guide}");
        run_recipe(&recipe);
        assert_eq!(
            std::fs::read(f.local.join("invoice[1].txt")).unwrap(),
            b"incoming\n"
        );
    }
    assert_eq!(f.w.git(&f.local, &["show", ":invoice1.txt"]), staged);
    assert_eq!(
        std::fs::read(f.local.join("invoice1.txt")).unwrap(),
        b"unstaged own work\n"
    );
}

#[test]
fn interrupted_restore_treats_the_selected_filename_literally() {
    for command in ["pull", "sync"] {
        interrupted_pathspec(command, false);
    }
}

#[test]
fn interrupted_deletion_treats_the_selected_filename_literally() {
    for command in ["pull", "sync"] {
        interrupted_pathspec(command, true);
    }
}

#[test]
fn an_undo_pin_never_follows_a_reused_worktree_registration() {
    let f = Fixture::new();
    let seed = f.w.p("seed");
    std::fs::write(seed.join("stable"), b"base\n").unwrap();
    f.w.git(&seed, &["add", "stable"]);
    f.w.git(&seed, &["commit", "-qm", "stable base"]);
    f.send_tip();
    f.w.git(&f.local, &["fetch", "-q", "origin"]);
    f.w.git(&f.local, &["merge", "--ff-only", "origin/main"]);
    f.w.git(&f.local, &["checkout", "--detach"]);
    let old = f.w.p("old/side");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    f.w.git(
        &f.local,
        &["worktree", "add", old.to_str().unwrap(), "main"],
    );
    let old_admin = f.w.git(&old, &["rev-parse", "--absolute-git-dir"]);
    f.w.commit(&seed, "remote-two", "incoming\n");
    f.send_tip();
    let pulled = f.invoke(&old, &["pull"]);
    assert!(pulled.status.success(), "{pulled:?}");
    std::fs::write(old.join("stable"), b"original edits\n").unwrap();
    let killed = f
        .command("undo")
        .current_dir(&old)
        .env("STW_UNDO_KILL_AT", "autostash-before-publish")
        .args(["--autostash", "--json"])
        .output()
        .unwrap();
    assert!(killed.status.code().is_none(), "{killed:?}");
    let pin = f.w.git(
        &old,
        &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"],
    );
    assert!(pin.starts_with("refs/stw/autostash/undo-"), "{pin}");
    let oid = f.w.git(&old, &["rev-parse", &pin]);
    assert_eq!(f.w.git(&old, &["status", "--porcelain"]), "");
    f.w.git(&f.local, &["worktree", "remove", old.to_str().unwrap()]);
    let fresh = f.w.p("new/side");
    std::fs::create_dir_all(fresh.parent().unwrap()).unwrap();
    f.w.git(
        &f.local,
        &[
            "worktree",
            "add",
            "-qb",
            "fresh",
            fresh.to_str().unwrap(),
            "HEAD",
        ],
    );
    let new_admin = f.w.git(&fresh, &["rev-parse", "--absolute-git-dir"]);
    assert_eq!(
        old_admin, new_admin,
        "Git must actually reuse the registration"
    );
    std::fs::write(fresh.join("other"), b"foreign\n").unwrap();
    f.w.git(&fresh, &["add", "other"]);
    f.w.git(&fresh, &["commit", "-qm", "foreign branch"]);
    let before_head = f.w.git(&fresh, &["rev-parse", "HEAD"]);
    let before_index = std::fs::read(PathBuf::from(&new_admin).join("index")).unwrap();
    let before_refs = f.w.git(
        &fresh,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    let before_file = std::fs::read(fresh.join("stable")).unwrap();
    let owner = pin.split('/').nth(3).unwrap();
    let recovery = format!("stw change recover {owner} {pin}");
    let list = f.invoke(&fresh, &["edits", "list", "--json"]);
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
        let output = f.invoke(&fresh, &args);
        assert!(!output.status.success(), "{args:?}: {output:?}");
        assert_eq!(std::fs::read(fresh.join("stable")).unwrap(), before_file);
        assert_eq!(
            std::fs::read(PathBuf::from(&new_admin).join("index")).unwrap(),
            before_index
        );
        assert_eq!(f.w.git(&fresh, &["rev-parse", "HEAD"]), before_head);
        assert_eq!(f.w.git(&fresh, &["rev-parse", &pin]), oid);
        assert_eq!(
            f.w.git(
                &fresh,
                &["for-each-ref", "--format=%(refname) %(objectname)"]
            ),
            before_refs
        );
    }
    let recovered = f.invoke(&fresh, &["change", "recover", owner, &pin, "--json"]);
    assert!(recovered.status.success(), "{recovered:?}");
    let recovered: serde_json::Value = serde_json::from_slice(&recovered.stdout).unwrap();
    let recovered = PathBuf::from(recovered["data"]["items"][0]["worktree"].as_str().unwrap());
    assert_eq!(
        std::fs::read(recovered.join("stable")).unwrap(),
        b"original edits\n"
    );
    assert_eq!(std::fs::read(fresh.join("stable")).unwrap(), before_file);
    assert_eq!(f.w.git(&fresh, &["rev-parse", &pin]), oid);
}
