#![cfg(unix)]

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use stw::git_runner::{BranchRef, DataRef, GitError, Hex40, Op, RemoteName, Runner};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn exact_checked_oids_are_sent_without_holding_a_review_lock() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["config", "user.name", "Example"]);
    git(&repo, &["config", "user.email", "example@example.test"]);
    std::fs::write(repo.join("public.txt"), "public\n").unwrap();
    git(&repo, &["add", "public.txt"]);
    git(&repo, &["commit", "-m", "public"]);
    let public = git(&repo, &["rev-parse", "HEAD"]);
    let private_file = dir.path().join("private");
    std::fs::write(&private_file, "private event bytes\n").unwrap();
    let blob = git(
        &repo,
        &["hash-object", "-w", private_file.to_str().unwrap()],
    );
    let mut mktree = Command::new("git")
        .current_dir(&repo)
        .arg("mktree")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    write!(
        mktree.stdin.take().unwrap(),
        "100644 blob {blob}\tprivate.cbor\n"
    )
    .unwrap();
    let result = mktree.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    let tree = String::from_utf8(result.stdout).unwrap().trim().to_owned();
    let private = git(&repo, &["commit-tree", &tree, "-m", "private"]);
    git(
        &repo,
        &[
            "update-ref",
            "refs/stw/v2/private-review/GGGGGGGGGGGGGGGGGGGGG",
            &private,
        ],
    );
    let lock = repo.join(".git/refs/stw/v2/private-review.lock");
    std::fs::write(&lock, "held by fixture\n").unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let fake = bin.join("git");
    let log = dir.path().join("transport-args");
    let escaped = log.to_str().unwrap().replace('\'', "'\\''");
    std::fs::write(&fake, format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'git version 2.45.0'; exit 0; fi\nprintf '%s\\n' \"$@\" >> '{escaped}'\nexit 0\n")).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let runner = Runner::from_env(vec![("PATH".into(), bin.into_os_string())]);
    let remote = RemoteName::parse("origin").unwrap();
    let branch = BranchRef::parse("refs/heads/main").unwrap();
    let data = DataRef::parse("refs/stw/data/changes/K7M39QW2X4TB0").unwrap();
    let operations = |oid: &str| {
        let oid = Hex40::parse(oid).unwrap();
        vec![
            Op::PushFastForward {
                remote: remote.clone(),
                branch: branch.clone(),
                new: oid,
            },
            Op::PublishBranch {
                remote: remote.clone(),
                branch: branch.clone(),
                new: oid,
                expected: None,
            },
            Op::DataPush {
                remote: remote.clone(),
                refs: vec![(data.clone(), oid)],
            },
        ]
    };
    for op in operations(&private) {
        let result = runner.run(&repo, op);
        assert!(matches!(result, Err(GitError::PrivateReview)), "{result:?}");
        assert!(!log.exists(), "private OID reached fake transport");
    }
    for op in operations(&public) {
        let result = runner.run(&repo, op);
        assert!(result.is_ok(), "public OID was blocked: {result:?}");
    }
    let args = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        args.matches(&format!("{public}:refs/heads/main")).count(),
        2,
        "{args}"
    );
    assert_eq!(
        args.matches(&format!("{public}:refs/stw/data/changes/K7M39QW2X4TB0"))
            .count(),
        1,
        "{args}"
    );
    assert_eq!(std::fs::read(&lock).unwrap(), b"held by fixture\n");
}
