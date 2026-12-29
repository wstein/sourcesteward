mod common;
use common::FixtureCommand as _;
use std::process::Command;

#[test]
fn bumps_only_the_gitlink_after_fetch() {
    let dir = tempfile::tempdir().unwrap();
    let run = |exe: &str, args: &[&str], ok: bool| {
        let out = Command::new(exe)
            .fixture_env_clear()
            .env(
                "PATH",
                std::env::join_paths(
                    std::iter::once(dir.path().join("bin"))
                        .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
                )
                .unwrap(),
            )
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.success(), ok, "{args:?} {out:?}");
        if exe == "git" || args.contains(&"--json") {
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        } else {
            String::from_utf8(out.stderr).unwrap()
        }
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
    let legacy = run(
        env!("CARGO_BIN_EXE_stw"),
        &["gitlink", "raise", "--help"],
        false,
    );
    assert!(legacy.contains("unrecognized subcommand"), "{legacy}");
    let bump = |extra: &[&str], ok| {
        run(
            env!("CARGO_BIN_EXE_stw"),
            &[&["repo", "bump", "projects/demo"][..], extra].concat(),
            ok,
        )
    };
    let bump_json = |extra: &[&str], ok| {
        let out = bump(&[extra, &["--json"]].concat(), ok);
        let doc: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(doc["schema_version"], 5);
        assert_eq!(doc["command"], "repo bump");
        jsonschema::validator_for(&stw_model::schema::setup_output("repo bump", true))
            .unwrap()
            .validate(&doc)
            .unwrap();
        doc
    };
    let bump_output = |extra: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .fixture_env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(dir.path())
            .args(["repo", "bump", "projects/demo"])
            .args(extra)
            .output()
            .unwrap()
    };
    let tracking_before = git(&[
        "-C",
        "projects/demo",
        "rev-parse",
        "refs/remotes/origin/main",
    ]);
    for json in [false, true] {
        let mut args = vec!["--dry-run", "--to", "xyz"];
        if json {
            args.push("--json");
        }
        let out = bump_output(&args);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        if json {
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(doc["outcome"], "refused", "{doc}");
            assert_eq!(doc["writes"], serde_json::json!([]));
        }
        assert_eq!(
            git(&[
                "-C",
                "projects/demo",
                "rev-parse",
                "refs/remotes/origin/main"
            ]),
            tracking_before
        );
    }
    // A refusal from the signer after fetch has advanced a tracking ref is a failed run.
    git(&["config", "commit.gpgsign", "true"]);
    git(&["config", "gpg.program", "/bin/false"]);
    let out = bump_output(&["--json"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let failed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(failed["error"]["code"], "refused", "{failed}");
    assert_eq!(failed["writes"], serde_json::json!(["local-ref"]));
    assert_eq!(git(&["rev-parse", "HEAD"]), first);
    git(&["config", "--unset", "commit.gpgsign"]);
    git(&["config", "--unset", "gpg.program"]);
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
    for json in [false, true] {
        let mut args = vec!["--dry-run"];
        if json {
            args.push("--json");
        }
        let out = bump_output(&args);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
    bump(&["--dry-run"], false);
    let denied = bump_json(&["--dry-run"], false);
    assert_eq!(denied["outcome"], "refused");
    assert!(denied["data"].is_null());
    assert!(denied["writes"].as_array().unwrap().is_empty());
    assert_eq!(denied["error"]["repo"], "projects/demo");
    assert_eq!(git(&["rev-parse", "HEAD"]), first);
    git(&[
        "-C",
        "projects/demo",
        "config",
        "remote.origin.fetch",
        "+refs/heads/*:refs/remotes/origin/*",
    ]);
    let mapping = |value: &str| {
        git(&[
            "-C",
            "projects/demo",
            "config",
            "remote.origin.fetch",
            value,
        ])
    };
    mapping("refs/heads/*:refs/remotes/origin/*");
    let no_force = bump(&["--dry-run"], false);
    assert!(no_force.contains("fetch mapping"), "{no_force}");
    mapping("+refs/heads/*:refs/remotes/origin/*");
    let remote_head = |branch: &str| git(&["-C", "remote.git", "symbolic-ref", "HEAD", branch]);
    remote_head("refs/heads/side");
    let stale = bump(&["--dry-run"], false);
    assert!(stale.contains("default branch"), "{stale}");
    remote_head("refs/heads/main");

    // Fail only the advertisement read after a successful local fetch.
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let shim = bin.join("git");
    let real_git = git(&["--exec-path"]);
    std::fs::write(
        &shim,
        format!(
            r#"#!/bin/sh
for arg do
    if [ "$arg" = ls-remote ]; then exit 128; fi
done
exec "{real_git}/git" "$@"
"#
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700)).unwrap();
    let denied = bump(&["--dry-run"], false);
    assert!(
        denied.contains("credential helper") && denied.contains("ls-remote"),
        "{denied}"
    );
    std::fs::remove_file(shim).unwrap();

    let snapshot = || {
        let mut files = std::collections::BTreeMap::new();
        for name in [
            ".git/index",
            ".git/HEAD",
            ".git/refs/heads/main",
            ".gitmodules",
            "projects/demo/.git",
        ] {
            files.insert(name, std::fs::read(dir.path().join(name)).unwrap());
        }
        (
            files,
            git(&["show-ref"]),
            git(&["-C", "projects/demo", "show-ref"]),
            git(&["status", "--porcelain"]),
        )
    };
    let before = snapshot();
    let warning = bump(&["--dry-run"], true);
    assert_eq!(before, snapshot());
    assert!(warning.contains("CI status unknown"), "{warning}");
    let preview = bump_json(&["--dry-run"], true);
    assert_eq!(preview["outcome"], "planned");
    assert_eq!(preview["writes"], serde_json::json!([]));
    assert_eq!(preview["notices"][0]["code"], "ci-not-green");
    let item = &preview["data"]["items"][0];
    assert_eq!(item["dry_run"], true);
    assert_eq!(item["repo"], "projects/demo");
    assert_eq!(item["changes"], serde_json::json!([]));
    assert_eq!(item["before"], old);
    assert_eq!(item["after"], new);
    assert_eq!(item["tip"], new);
    assert_eq!(item["branch"], "refs/remotes/origin/main");
    assert_eq!(item["ci"], "unknown");
    assert!(item["commit"].is_null());
    assert_eq!(before, snapshot());
    git(&[
        "-C",
        "projects/demo",
        "commit",
        "--allow-empty",
        "-m",
        "local",
    ]);
    let local = git(&["-C", "projects/demo", "rev-parse", "HEAD"]);
    bump(&["--to", &local], false);
    assert_eq!(git(&["-C", "projects/demo", "rev-parse", "HEAD"]), local);
    assert_eq!(git(&["rev-parse", "HEAD:projects/demo"]), old);
    std::fs::write(dir.path().join("other"), "staged").unwrap();
    git(&["add", "other"]);
    bump(&[], false);
    // A successful fetch can move a tracking ref before the staged index blocks the commit.
    git(&[
        "-C",
        "projects/demo",
        "update-ref",
        "refs/remotes/origin/main",
        &old,
    ]);
    let partial = bump_json(&["--dry-run"], false);
    assert_eq!(partial["outcome"], "failed");
    assert_eq!(partial["writes"], serde_json::json!(["local-ref"]));
    assert_eq!(partial["data"]["items"][0]["before"], old);
    assert_eq!(partial["data"]["items"][0]["after"], new);
    assert_eq!(
        git(&["-C", "projects/demo", "rev-parse", "origin/main"]),
        new
    );
    assert_eq!(git(&["rev-parse", "HEAD"]), first);
    git(&["reset"]);
    let key = dir.path().join("signer");
    run(
        "ssh-keygen",
        &["-q", "-t", "ed25519", "-N", "", "-f", key.to_str().unwrap()],
        true,
    );
    git(&["config", "user.signingkey", key.to_str().unwrap()]);
    git(&["config", "gpg.format", "ssh"]);
    git(&["config", "commit.gpgsign", "true"]);
    let written = bump_json(&[], true);
    assert_eq!(written["outcome"], "done");
    let item = &written["data"]["items"][0];
    assert_eq!(item["dry_run"], false);
    assert_eq!(item["commit"], git(&["rev-parse", "HEAD"]));
    assert_eq!(item["before"], old);
    assert_eq!(item["after"], new);
    let writes = written["writes"].as_array().unwrap();
    assert!(writes.contains(&serde_json::json!("index")));
    assert!(writes.contains(&serde_json::json!("local-ref")));
    assert!(git(&["cat-file", "commit", "HEAD"]).contains("gpgsig -----BEGIN SSH SIGNATURE-----"));
    let same = bump(&[], false);
    assert!(same.contains("already at"), "{same}");
    assert_eq!(git(&["rev-parse", "HEAD:projects/demo"]), new);
    bump(&["--to", &old], false);
    assert_eq!(git(&["-C", "projects/demo", "rev-parse", "HEAD"]), local);
    assert!(git(&["diff", "--cached", "--name-only"]).is_empty());
    let body = git(&["log", "-1", "--format=%B"]);
    assert!(body.contains(&old) && body.contains(&new) && body.contains("origin/main"));
}
