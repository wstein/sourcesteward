mod common;
use common::FixtureCommand as _;
use std::process::Command;

#[test]
fn raises_only_the_gitlink_after_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let run = |exe: &str, args: &[&str], ok: bool| {
        let out = Command::new(exe)
            .fixture_env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.success(), ok, "{args:?} {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let git = |args: &[&str]| run("git", args, true);
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.org"]);
    git(&["config", "--global", "user.name", "Test"]);
    git(&["config", "--global", "user.email", "test@example.org"]);
    git(&["init", "--bare", "-b", "main", "remote.git"]);
    git(&["clone", "remote.git", "source"]);
    for msg in ["old", "new"] {
        git(&[
            "-C",
            "source",
            "commit",
            "--allow-empty",
            "-m",
            msg,
            "--author=Test <test@example.org>",
        ]);
        git(&["-C", "source", "push", "origin", "main"]);
        if msg == "old" {
            git(&[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "./remote.git",
                "projects/demo",
            ]);
            git(&["commit", "-m", "bind"]);
        }
    }
    let old = git(&["rev-parse", "HEAD:projects/demo"]);
    let first = git(&["rev-parse", "HEAD"]);
    let new = git(&["-C", "source", "rev-parse", "HEAD"]);
    let raise = |extra: &[&str], ok| {
        run(
            env!("CARGO_BIN_EXE_stw"),
            &[&["gitlink", "raise", "projects/demo"][..], extra].concat(),
            ok,
        )
    };
    git(&["-C", "source", "push", "origin", "main:side"]);
    git(&["-C", "projects/demo", "fetch", "origin"]);
    git(&[
        "-C",
        "projects/demo",
        "update-ref",
        "refs/remotes/origin/main",
        &new,
    ]);
    git(&[
        "-C",
        "projects/demo",
        "config",
        "remote.origin.fetch",
        "+refs/heads/side:refs/remotes/origin/side",
    ]);
    raise(&["--dry-run"], false);
    assert_eq!(git(&["rev-parse", "HEAD"]), first);
    git(&[
        "-C",
        "projects/demo",
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ]);
    raise(&["--dry-run"], true);
    git(&[
        "-C",
        "projects/demo",
        "commit",
        "--allow-empty",
        "-m",
        "local",
    ]);
    let local = git(&["-C", "projects/demo", "rev-parse", "HEAD"]);
    raise(&["--to", &local], false);
    assert_eq!(git(&["-C", "projects/demo", "rev-parse", "HEAD"]), local);
    assert_eq!(git(&["rev-parse", "HEAD:projects/demo"]), old);
    std::fs::write(dir.path().join("other"), "staged").unwrap();
    git(&["add", "other"]);
    raise(&[], false);
    git(&["reset"]);
    raise(&[], true);
    assert_eq!(git(&["rev-parse", "HEAD:projects/demo"]), new);
    raise(&["--to", &old], false);
    assert_eq!(git(&["-C", "projects/demo", "rev-parse", "HEAD"]), local);
    assert!(git(&["diff", "--cached", "--name-only"]).is_empty());
    let body = git(&["log", "-1", "--format=%B"]);
    assert!(body.contains(&old) && body.contains(&new) && body.contains("origin/main"));
}
