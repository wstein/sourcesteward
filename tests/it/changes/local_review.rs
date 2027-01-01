//! Local review workflow and metadata proofs in disposable repositories.
use super::change::retarget;
use std::{fs, path::Path, process::Command, thread};

use serde_json::{json, Value};

use super::change::{commit, fixture, gcommit, git, json as change, start};

fn review(repo: &Path, agent: &str, args: &[&str], exit: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env_remove("STW_MODEL")
        .arg("review")
        .args(args)
        .args(["--as", agent, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
}

fn saved(repo: &Path) -> (String, std::path::PathBuf, String) {
    let (id, worktree) = start(repo);
    let head = commit(&worktree, "notes.txt", "first\nsecond\n", "Work one");
    change(&worktree, &["save", &id], 0);
    (id, worktree, head)
}

#[test]
fn local_review_roundtrip_with_exact_model_and_finding() {
    let fx = fixture();
    let (id, worktree, head) = saved(&fx.path);
    retarget(&fx.path, &id, "self-review-target");
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let meta = format!("refs/stw/review/{id}/meta");
    let config = fs::read(fx.path.join(".git/config")).unwrap();
    let claimed = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["claim", &id, "--as", "terra-1", "--json"])
        .output()
        .unwrap();
    assert!(claimed.status.success(), "{claimed:?}");
    let start = review(
        &fx.path,
        "coordinator",
        &[
            "start",
            &id,
            "--model",
            "Terra/1",
            "--reviewer",
            "sol-1",
            "--reviewer",
            "sol-2",
        ],
        0,
    );
    assert_eq!(start["request"]["model"], "Terra/1");
    assert_eq!(git(&fx.path, &["rev-parse", &format!("{meta}^2")]), head);
    assert_eq!(git(&fx.path, &["rev-parse", &format!("{meta}^3")]), base);
    let self_vote = review(
        &fx.path,
        "terra-1",
        &[
            "post",
            "--head",
            &head,
            "--model",
            "Sol",
            "--vote",
            "Code-Review=+2",
        ],
        0,
    );
    assert_eq!(self_vote["line"], "");
    let self_status = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(
        self_status["data"]["items"][0]["review"]["code_review"],
        Value::Null
    );
    assert_eq!(
        self_status["data"]["items"][0]["patch_sets"][0]["votes"][0]["independent"],
        false
    );
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &id], 2)["code"],
        "unverified-author"
    );
    let steal = |agent: &str| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args(["claim", &id, "--steal", "--as", agent, "--json"])
            .output()
            .unwrap()
    };
    assert!(steal("terra-2").status.success());
    assert_eq!(
        review(&fx.path, "terra-2", &["check", &id], 2)["code"],
        "unverified-author"
    );
    git(&fx.path, &["branch", "-f", "self-review-target", &base]);
    let refused = change(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            "refs/heads/self-review-target",
            "--expect-head",
            &head,
            "--expect-target",
            &base,
        ],
        2,
    );
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(
        git(&fx.path, &["rev-parse", "refs/heads/self-review-target"]),
        base
    );
    assert!(steal("terra-1").status.success());
    let comment = [
        "comment",
        "--head",
        &head,
        "--file",
        "notes.txt",
        "--line",
        "2",
        "--severity",
        "blocking",
        "--text",
        "Please revise",
    ];
    let result = review(&fx.path, "sol-1", &comment, 0);
    assert_eq!(
        result["data"]["items"][0]["changes"][0]["finding"]["id"],
        format!("{id}/1#c1")
    );
    let full = result["data"]["items"][0]["changes"][0]["finding"]["id"]
        .as_str()
        .unwrap();
    let wrong = format!("{id}/2#c1");
    assert_eq!(
        review(
            &fx.path,
            "terra-1",
            &[
                "resolve",
                "--head",
                &head,
                &wrong,
                "--resolved",
                "--by-head",
                &head
            ],
            2
        )["error"]["code"],
        "unknown-comment"
    );
    assert_eq!(
        git(&fx.path, &["ls-tree", "--name-only", &meta]),
        "comments.json"
    );
    assert_eq!(
        review(
            &fx.path,
            "sol-2",
            &["post", "--head", &head, "--vote", "Code-Review=+2"],
            2
        )["code"],
        "clear-with-open-blocking"
    );
    review(
        &fx.path,
        "sol-1",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    let before_refusal = git(&fx.path, &["rev-parse", &meta]);
    let denied = review(
        &fx.path,
        "sol-2",
        &[
            "resolve",
            "--head",
            &head,
            full,
            "--resolved",
            "--by-head",
            &head,
        ],
        2,
    );
    assert_eq!(denied["error"]["code"], "not-author");
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("request owner, the Change work owner or a human"),
        "{denied}"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), before_refusal);
    let fixed = commit(&worktree, "notes.txt", "first\nupdated\n", "Fix finding");
    change(&worktree, &["save", &id], 0);
    let prior = git(&fx.path, &["rev-parse", &meta]);
    let reason_before_resolve = fx.path.join("before-resolve.txt");
    fs::write(&reason_before_resolve, "Review rationale").unwrap();
    assert_eq!(
        review(
            &fx.path,
            "sol-1",
            &[
                "post",
                "--head",
                &fixed,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason_before_resolve.to_str().unwrap()
            ],
            2
        )["code"],
        "clear-with-open-blocking"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), prior);
    review(
        &fx.path,
        "terra-1",
        &[
            "resolve",
            "--head",
            &head,
            "c1",
            "--resolved",
            "--by-head",
            &fixed,
        ],
        0,
    );
    let inbox = review(&fx.path, "sol-1", &["inbox"], 0);
    assert!(inbox["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["head"] == fixed && row["kind"] == "re-review"));

    let inherited_before = git(&fx.path, &["rev-parse", &meta]);
    let invalid_reason = fx.path.join("bad-reason.txt");
    fs::write(&invalid_reason, "Review: invalid protocol").unwrap();
    assert_eq!(
        review(
            &fx.path,
            "sol-1",
            &[
                "post",
                "--head",
                &fixed,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                invalid_reason.to_str().unwrap()
            ],
            2
        )["code"],
        "usage"
    );
    assert_eq!(
        review(
            &fx.path,
            "sol-1",
            &[
                "comment",
                "--head",
                &fixed,
                "--file",
                "notes.txt",
                "--line",
                "1",
                "--severity",
                "nit",
                "--text",
                "Invalid reply",
                "--reply-to",
                "c9"
            ],
            2
        )["error"]["code"],
        "unknown-comment"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), inherited_before);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Checked the changed lines and test results.").unwrap();
    assert_eq!(
        review(
            &fx.path,
            "sol-1",
            &["post", "--head", &fixed, "--vote", "Code-Review=+2"],
            2
        )["code"],
        "clear-rationale-required"
    );
    let clear = review(
        &fx.path,
        "sol-1",
        &[
            "post",
            "--head",
            &fixed,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
            "--model",
            "Sol/1",
        ],
        0,
    );
    assert!(matches!(
        stw::review::parse_strict(clear["line"].as_str().unwrap()),
        Some(stw::review::Line::Review { .. })
    ));
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &fixed, "--vote", "Code-Review=+1"],
        0,
    );
    assert_eq!(
        review(
            &fx.path,
            "sol-2",
            &["post", "--head", &fixed, "--vote", "Verified=+1"],
            2
        )["code"],
        "reserved-label"
    );
    let json = review(&fx.path, "terra-1", &["status", &id], 0);
    let versions = json["data"]["items"][0]["patch_sets"].as_array().unwrap();
    assert_eq!(json["data"]["items"][0]["phase"], "ready-to-land");
    assert_eq!(json["data"]["items"][0]["head"], fixed);
    assert_eq!(json["data"]["items"][0]["review"]["code_review"], 2);
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[1]["votes"][0]["by"], "sol-1");
    assert_eq!(versions[1]["votes"][0]["value"], 2);
    assert_eq!(versions[1]["votes"][0]["model"], "Sol/1");
    assert_eq!(versions[1]["votes"][1]["label"], "Code-Review");
    assert_eq!(versions[1]["votes"][1]["value"], 1);
    assert_eq!(json["data"]["items"][0]["review"]["open"]["blocking"], 0);
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &id], 0)["head"],
        fixed
    );
    assert_eq!(
        review(&fx.path, "terra-1", &["inbox"], 0)["data"]["items"][0]["kind"],
        "ready-to-land"
    );
    assert_eq!(
        git(
            &fx.path,
            &["for-each-ref", "--format=%(refname)", "refs/stw/review"]
        ),
        meta
    );
    assert_eq!(
        git(
            &fx.path,
            &[
                "show",
                "-s",
                "--format=%(trailers:key=Code-Review,valueonly)",
                &meta
            ]
        ),
        "+1"
    );
    review(
        &fx.path,
        "terra-1",
        &["post", "--head", &fixed, "--vote", "Code-Review=+2"],
        0,
    );
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &id], 0)["head"],
        fixed
    );
    assert_eq!(fs::read(fx.path.join(".git/config")).unwrap(), config);
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), base);
    let mut reply = comment.to_vec();
    reply.extend(["--reply-to", full]);
    let response = review(&fx.path, "sol-1", &reply, 0);
    assert_eq!(
        response["data"]["items"][0]["changes"][0]["finding"]["reply_to"], full,
        "{response}"
    );
}

#[test]
fn legacy_finding_numbers_survive_the_transition() {
    use std::{io::Write, process::Stdio};
    let fx = fixture();
    let (id, worktree, prior) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let comment = |head: &str| {
        review(
            &fx.path,
            "sol-1",
            &[
                "comment",
                "--head",
                head,
                "--file",
                "notes.txt",
                "--line",
                "2",
                "--severity",
                "nit",
                "--text",
                "Review text",
            ],
            0,
        )["data"]["items"][0]["changes"][0]["finding"]["id"]
            .clone()
    };
    assert_eq!(comment(&prior), format!("{id}/1#c1"));
    assert_eq!(comment(&prior), format!("{id}/1#c2"));
    let head = commit(&worktree, "notes.txt", "first\nupdated\n", "Next patch set");
    change(&worktree, &["save", &id], 0);
    assert_eq!(comment(&head), format!("{id}/2#c3"));
    let meta = format!("refs/stw/review/{id}/meta");
    let replace_id = |new_id: &str| {
        let payload = git(&fx.path, &["show", &format!("{meta}:comments.json")]);
        let mut value: Value = serde_json::from_str(&payload).unwrap();
        value["id"] = json!(new_id);
        let file = fx.path.join("finding.json");
        fs::write(&file, value.to_string()).unwrap();
        let blob = git(
            &fx.path,
            &["hash-object", "-w", "--", file.to_str().unwrap()],
        );
        let mut tree_writer = Command::new("git")
            .current_dir(&fx.path)
            .arg("mktree")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            tree_writer.stdin.take().unwrap(),
            "100644 blob {blob}\tcomments.json"
        )
        .unwrap();
        let output = tree_writer.wait_with_output().unwrap();
        assert!(output.status.success());
        let tree = String::from_utf8(output.stdout).unwrap();
        let parents = git(&fx.path, &["show", "-s", "--format=%P", &meta]);
        let parents: Vec<_> = parents.split_whitespace().collect();
        let message = git(&fx.path, &["show", "-s", "--format=%B", &meta]);
        let corrupted = git(
            &fx.path,
            &[
                "commit-tree",
                tree.trim(),
                "-p",
                parents[0],
                "-p",
                parents[1],
                "-p",
                parents[2],
                "-m",
                &message,
            ],
        );
        git(&fx.path, &["update-ref", &meta, &corrupted]);
    };
    replace_id("c1");
    review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(comment(&head), format!("{id}/2#c4"));
    for (version, finding) in [(&prior, "c1"), (&prior, "c2"), (&head, "c1")] {
        review(
            &fx.path,
            "sol-1",
            &[
                "resolve",
                "--head",
                version,
                finding,
                "--withdrawn",
                "--note",
                "Reviewed",
            ],
            0,
        );
    }
    assert_eq!(comment(&head), format!("{id}/2#c5"));
    replace_id("c3");
    assert_eq!(
        review(&fx.path, "terra-1", &["status", &id], 3)["error"]["code"],
        "incomplete"
    );
}

#[test]
fn finding_numbers_continue_across_patch_sets() {
    let fx = fixture();
    let (id, worktree, prior) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let comment = |head: &str| {
        review(
            &fx.path,
            "sol-1",
            &[
                "comment",
                "--head",
                head,
                "--file",
                "notes.txt",
                "--line",
                "2",
                "--severity",
                "nit",
                "--text",
                "Review text",
            ],
            0,
        )["data"]["items"][0]["changes"][0]["finding"]["id"]
            .clone()
    };
    assert_eq!(comment(&prior), format!("{id}/1#c1"));
    let head = commit(&worktree, "notes.txt", "first\nupdated\n", "Next patch set");
    change(&worktree, &["save", &id], 0);
    assert_eq!(comment(&head), format!("{id}/2#c2"));
    assert_eq!(comment(&head), format!("{id}/2#c3"));
}

#[test]
fn inherited_request_without_claim_does_not_transfer_owner_or_enable_self_clear() {
    let fx = fixture();
    let (id, worktree, prior) = saved(&fx.path);
    retarget(&fx.path, &id, "inherited-review-target");
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    assert_eq!(git(&fx.path, &["for-each-ref", "refs/stw/claim"]), "");
    review(&fx.path, "terra-1", &["start", &id], 0);
    let head = commit(&worktree, "notes.txt", "first\nupdated\n", "Next patch set");
    change(&worktree, &["save", &id], 0);
    review(
        &fx.path,
        "sol-1",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "2",
            "--severity",
            "nit",
            "--text",
            "Review new text",
        ],
        0,
    );
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    let version = &status["data"]["items"][0]["patch_sets"][1];
    assert_eq!(status["data"]["items"][0]["patch_sets"][0]["head"], prior);
    assert_eq!(
        version["request"]["inherited_from"],
        status["data"]["items"][0]["patch_sets"][0]["id"]
    );
    assert_eq!(version["request"]["by"], "sol-1");
    assert_eq!(status["data"]["items"][0]["workflow"]["owner"], "terra-1");

    let reason = fx.path.join("self-review-reason");
    fs::write(&reason, "Reviewed exact changes").unwrap();
    let vote = review(
        &fx.path,
        "terra-1",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(vote["line"], "");
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &id], 2)["code"],
        "unverified-author"
    );
    git(
        &fx.path,
        &["branch", "-f", "inherited-review-target", &base],
    );
    let refused = change(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            "refs/heads/inherited-review-target",
            "--expect-head",
            &head,
            "--expect-target",
            &base,
        ],
        2,
    );
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", "refs/heads/inherited-review-target"]
        ),
        base
    );
}

#[test]
fn invalid_review_body_files_are_usage_errors_without_writes() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reference = format!("refs/stw/review/{id}/meta");
    let before = git(&fx.path, &["rev-parse", &reference]);
    let invalid = fx.path.join("invalid-utf8");
    fs::write(&invalid, [0xff]).unwrap();
    let large = fx.path.join("large-body");
    fs::write(&large, "x".repeat(16_385)).unwrap();
    let at_limit = fx.path.join("at-limit");
    fs::write(&at_limit, "x".repeat(16_384)).unwrap();
    let missing = fx.path.join("missing-body");
    let dangling = fx.path.join("dangling-body");
    symlink(&missing, &dangling).unwrap();
    let denied = fx.path.join("denied-body");
    fs::write(&denied, "fixture").unwrap();
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o000)).unwrap();
    let mut cases = vec![
        (missing, "cannot open review body file:"),
        (invalid, "cannot read review body:"),
        (large, "review body exceeds 16 KiB"),
        (at_limit, "text must contain no more than 2000 characters"),
        (fx.path.clone(), "cannot read review body:"),
        (dangling, "cannot open review body file:"),
    ];
    // Root may read a mode-000 regular file; assert the ordinary-user case
    // when the operating system actually denies the test process access.
    if fs::File::open(&denied).is_err() {
        cases.push((denied.clone(), "cannot open review body file:"));
    }
    for (path, message) in cases {
        let result = review(
            &fx.path,
            "sol-1",
            &[
                "post",
                "--head",
                &head,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                path.to_str().unwrap(),
            ],
            2,
        );
        assert_eq!(result["code"], "usage");
        assert!(
            result["message"].as_str().unwrap().starts_with(message),
            "{path:?}: {result}"
        );
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
    }
    fs::set_permissions(&denied, fs::Permissions::from_mode(0o600)).unwrap();
}

#[test]
fn review_body_pipe_without_writer_refuses_and_writer_input_remains_supported() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reference = format!("refs/stw/review/{id}/meta");
    let before = git(&fx.path, &["rev-parse", &reference]);
    let fifo = fx.path.join("review-body.fifo");
    assert!(Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    let run = |mut command: Command| {
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("review body-file blocked on pipe input");
            }
            thread::sleep(Duration::from_millis(10));
        }
        child.wait_with_output().unwrap()
    };
    let command = |path: &Path| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
        command.current_dir(&fx.path).args([
            "review",
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            path.to_str().unwrap(),
            "--as",
            "sol-1",
            "--json",
        ]);
        command
    };
    let refused = run(command(&fifo));
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let refused: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(refused["code"], "usage");
    assert!(
        refused["message"].as_str().unwrap().contains("pipe"),
        "{refused}"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);

    // A connected writer that never closes is also bounded. Its process
    // is ours and is reaped after the review reader returns.
    let mut stalled = Command::new("sh")
        .args([
            "-c",
            "exec 3>\"$1\"; printf 'Incomplete body' >&3; exec sleep 5",
            "sh",
            fifo.to_str().unwrap(),
        ])
        .spawn()
        .unwrap();
    let refused = run(command(&fifo));
    if stalled.try_wait().unwrap().is_none() {
        stalled.kill().unwrap();
    }
    stalled.wait().unwrap();
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let refused: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(refused["code"], "usage");
    assert!(
        refused["message"].as_str().unwrap().contains("pipe"),
        "{refused}"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);

    let mut empty_substitution = Command::new("bash");
    empty_substitution.current_dir(&fx.path).args([
        "-c",
        "exec \"$1\" review post --head \"$2\" --vote Code-Review=+2 --body-file <(true) --as sol-2 --json",
        "bash",
        env!("CARGO_BIN_EXE_stw"),
        &head,
    ]);
    let refused = run(empty_substitution);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    let refused: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(refused["code"], "usage");
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("pipe has no readable input"),
        "{refused}"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);

    let mut writer = Command::new("sh")
        .args([
            "-c",
            "sleep 0.1; printf 'Reviewed the exact changes.' > \"$1\"",
            "sh",
            fifo.to_str().unwrap(),
        ])
        .spawn()
        .unwrap();
    let accepted = run(command(&fifo));
    if writer.try_wait().unwrap().is_none() {
        writer.kill().unwrap();
    }
    writer.wait().unwrap();
    assert_eq!(accepted.status.code(), Some(0), "{accepted:?}");
    let accepted: Value = serde_json::from_slice(&accepted.stdout).unwrap();
    assert!(accepted["line"]
        .as_str()
        .unwrap()
        .starts_with("Review: CLEAR "));
    assert!(accepted["entry"]["body"]
        .as_str()
        .unwrap()
        .contains("Reviewed the exact changes."));
    let mut substitution = Command::new("bash");
    substitution.current_dir(&fx.path).args(["-c", "exec \"$1\" review post --head \"$2\" --vote Code-Review=+2 --body-file <(printf 'Reviewed via process substitution.') --as sol-2 --json", "bash", env!("CARGO_BIN_EXE_stw"), &head]);
    let accepted = run(substitution);
    assert_eq!(accepted.status.code(), Some(0), "{accepted:?}");
    let accepted: Value = serde_json::from_slice(&accepted.stdout).unwrap();
    assert!(accepted["line"]
        .as_str()
        .unwrap()
        .starts_with("Review: CLEAR "));
    assert!(accepted["entry"]["body"]
        .as_str()
        .unwrap()
        .contains("Reviewed via process substitution."));
}

#[test]
fn review_protocol_body_and_canonical_history_are_guarded() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reference = format!("refs/stw/review/{id}/meta");
    let tip = git(&fx.path, &["rev-parse", &reference]);
    let reason = fx.path.join("protocol-body");
    fs::write(&reason, "Carried-over: forged\nReason").unwrap();
    assert_eq!(
        review(
            &fx.path,
            "sol-1",
            &[
                "post",
                "--head",
                &head,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason.to_str().unwrap()
            ],
            2
        )["code"],
        "usage"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), tip);
    let tree = git(&fx.path, &["rev-parse", &format!("{tip}^{{tree}}")]);
    let parent = git(&fx.path, &["rev-parse", &format!("{tip}^1")]);
    let base = git(&fx.path, &["rev-parse", &format!("{tip}^3")]);
    let message = git(&fx.path, &["show", "-s", "--format=%B", &tip]);
    let mut lines: Vec<_> = message.lines().collect();
    // These known canonical trailers have valid individual values. Swapping
    // their ordering tests canonical reconstruction rather than JSON parsing.
    let sequence = lines
        .iter()
        .position(|line| line.starts_with("Stw-Sequence: "))
        .unwrap();
    let action = lines
        .iter()
        .position(|line| line.starts_with("Stw-Action: "))
        .unwrap();
    lines.swap(sequence, action);
    let wrong = git(
        &fx.path,
        &[
            "commit-tree",
            &tree,
            "-p",
            &parent,
            "-p",
            &head,
            "-p",
            &base,
            "-m",
            &lines.join("\n"),
        ],
    );
    git(&fx.path, &["update-ref", &reference, &wrong, &tip]);
    assert_eq!(
        review(&fx.path, "terra-1", &["status", &id], 3)["error"]["code"],
        "incomplete"
    );
}

#[test]
fn blocking_finding_without_negative_vote_sets_owner_workflow() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    review(
        &fx.path,
        "sol-1",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Fix first line",
        ],
        0,
    );
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    let row = &status["data"]["items"][0];
    assert_eq!(row["patch_sets"][0]["verdict"], "no-review");
    assert_eq!(row["phase"], "changes-requested");
    assert_eq!(row["workflow"]["next_action"], "fix-findings");
    assert_eq!(
        review(&fx.path, "terra-1", &["inbox"], 0)["data"]["items"][0]["kind"],
        "fix-findings"
    );
}

#[test]
fn publish_keeps_review_and_claim_refs_local() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    let remote = crate::common::tempdir();
    git(remote.path(), &["init", "-q", "--bare"]);
    fx.set_origin_url(remote.path().to_str().unwrap());
    let claimed = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["claim", &id, "--as", "terra-1", "--json"])
        .output()
        .unwrap();
    assert!(claimed.status.success(), "{claimed:?}");
    review(
        &fx.path,
        "terra-1",
        &["start", &id, "--deliver", "publish"],
        0,
    );
    let reason = fx.path.join("publish-review-reason");
    fs::write(&reason, "Checked the exact fixture patch").unwrap();
    review(
        &fx.path,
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
        0,
    );
    let local_refs = git(
        &fx.path,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/stw/review",
            "refs/stw/claim",
        ],
    );
    assert_eq!(local_refs.lines().count(), 2);
    let home = crate::common::tempdir();
    let publish = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env_remove("GIT_CONFIG_GLOBAL")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "change",
            "publish",
            &id,
            "--branch",
            "review-fixture",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(publish.status.success(), "{publish:?}");
    assert_eq!(
        git(remote.path(), &["for-each-ref", "--format=%(refname)"]),
        "refs/heads/review-fixture"
    );
    assert_eq!(
        git(remote.path(), &["rev-parse", "refs/heads/review-fixture"]),
        head
    );
    assert_eq!(
        git(
            &fx.path,
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/stw/review",
                "refs/stw/claim"
            ]
        ),
        // publish releases the claim and leaves the review record as it was
        local_refs
            .lines()
            .filter(|line| line.starts_with("refs/stw/review"))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Import canonical vote actions in one Git process. The real request and vote
/// supply the exact message format and provenance parents for the fixture.
fn import_review_votes(repo: &Path, tip: &str, head: &str, base: &str) -> String {
    use std::{fmt::Write as _, io::Write as _, process::Stdio};

    let template = git(repo, &["show", "-s", "--format=%B", tip]);
    assert!(template.contains("Stw-Sequence: 2\n"));
    let identity = git(repo, &["show", "-s", "--format=%cn <%ce>", tip]);
    let imported = "refs/stw/test-review-limit";
    let marks = repo.join(".git/review-limit-marks");
    let mut stream = String::new();
    for number in 3..=999 {
        let message =
            template.replace("Stw-Sequence: 2\n", &format!("Stw-Sequence: {number}\n")) + "\n";
        let previous = if number == 3 {
            tip.to_owned()
        } else {
            format!(":{}", number - 1)
        };
        write!(stream, "commit {imported}\nmark :{number}\ncommitter {identity} 1700000000 +0000\ndata {}\n{message}\nfrom {previous}\nmerge {head}\nmerge {base}\ndeleteall\n\n", message.len()).unwrap();
    }
    let mut process = Command::new("git")
        .current_dir(repo)
        .args([
            "-c",
            "maintenance.auto=false",
            "fast-import",
            "--quiet",
            &format!("--export-marks={}", marks.display()),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process
        .stdin
        .take()
        .unwrap()
        .write_all(stream.as_bytes())
        .unwrap();
    let output = process.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let marks = fs::read_to_string(marks).unwrap();
    marks
        .lines()
        .find_map(|line| line.strip_prefix(":999 "))
        .unwrap()
        .to_owned()
}

fn assert_incomplete_review(doc: Value) {
    if doc["schema_version"] == 5 {
        assert_eq!(doc["outcome"], "failed");
        assert_eq!(doc["error"]["code"], "incomplete");
        assert_eq!(doc.get("data"), Some(&Value::Null));
    } else {
        assert_eq!(doc["v"], 1);
        assert_eq!(doc["code"], "incomplete");
        assert_eq!(doc["state"], "unknown");
        assert_eq!(doc["incomplete"], true);
    }
}

#[test]
fn review_action_history_limits_read_and_append() {
    let fx = fixture();
    let (id, worktree, head) = saved(&fx.path);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let vote = ["post", "--head", &head, "--vote", "Code-Review=+1"];
    review(&fx.path, "sol-1", &vote, 0);
    let reference = format!("refs/stw/review/{id}/meta");
    let tip = git(&fx.path, &["rev-parse", &reference]);
    let below = import_review_votes(&fx.path, &tip, &head, &base);
    git(&fx.path, &["update-ref", &reference, &below, &tip]);
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(
        {
            let ps = &status["data"]["items"][0]["patch_sets"][0];
            assert_eq!(ps["request"]["state"], "open");
            ps["votes"].as_array().unwrap().len() + 1
        },
        999
    );
    let last = review(&fx.path, "sol-1", &vote, 0);
    assert_eq!(last["entry"]["seq"], 1000);
    let at_limit = git(&fx.path, &["rev-parse", &reference]);
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(
        {
            let ps = &status["data"]["items"][0]["patch_sets"][0];
            assert_eq!(ps["request"]["state"], "open");
            ps["votes"].as_array().unwrap().len() + 1
        },
        1000
    );
    let refusal = review(&fx.path, "sol-1", &vote, 3);
    assert_eq!(refusal["message"], "review history reached 1000 actions");
    assert_incomplete_review(refusal);
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), at_limit);
    // The limit counts actions across patch sets, not just sequence numbers.
    // Start of a new patch set at 1000 would have sequence 1, but must refuse.
    let next = commit(&worktree, "notes.txt", "updated\n", "Second patch set");
    change(&worktree, &["save", &id], 0);
    let refusal = review(&fx.path, "terra-1", &["start", &id], 3);
    assert_eq!(refusal["message"], "review history reached 1000 actions");
    assert_incomplete_review(refusal);
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), at_limit);
    // Obtain a genuinely canonical new-patch-set request at 999 actions,
    // then attach that action to the original 1000-action tip in the fixture.
    git(&fx.path, &["update-ref", &reference, &below, &at_limit]);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let request = git(&fx.path, &["rev-parse", &reference]);
    let tree = git(&fx.path, &["rev-parse", &format!("{request}^{{tree}}")]);
    let message = git(&fx.path, &["show", "-s", "--format=%B", &request]);
    let overflow = git(
        &fx.path,
        &[
            "commit-tree",
            &tree,
            "-p",
            &at_limit,
            "-p",
            &next,
            "-p",
            &base,
            "-m",
            &message,
        ],
    );
    git(&fx.path, &["update-ref", &reference, &overflow, &request]);
    for args in [vec!["status", &id], vec!["check", &id], vec!["inbox"]] {
        let refusal = review(&fx.path, "terra-1", &args, 3);
        let message = if args[0] == "check" {
            &refusal["message"]
        } else {
            &refusal["error"]["message"]
        };
        assert_eq!(message, "review history exceeds 1000 actions");
        assert_incomplete_review(refusal);
    }
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), overflow);
}

#[test]
fn overdepth_history_fails_closed_in_status_check_and_inbox() {
    let fx = fixture();
    let (id, worktree, mut head) = saved(&fx.path);
    let mut base = git(&fx.path, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reason = fx.path.join("carry-reason");
    fs::write(&reason, "Checked the exact fixture patch").unwrap();
    review(
        &fx.path,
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
        0,
    );
    let reference = format!("refs/stw/review/{id}/meta");
    for number in 1..=17 {
        let onto = commit(
            &fx.path,
            &format!("advance-{number}"),
            "unrelated\n",
            &format!("Advance {number}"),
        );
        git(&worktree, &["rebase", "--onto", &onto, &base]);
        change(&worktree, &["save", &id], 0);
        let next = git(&worktree, &["rev-parse", "HEAD"]);
        if number < 17 {
            review(
                &fx.path,
                "sol-2",
                &["carry", "--from", &head, "--to", &next],
                0,
            );
        } else {
            assert_eq!(
                review(
                    &fx.path,
                    "sol-2",
                    &["carry", "--from", &head, "--to", &next],
                    2
                )["code"],
                "open-blocking"
            );
            // Deliberately represent an otherwise canonical 17th carry in a
            // disposable ref, so the reader must enforce the independent bound.
            let tip = git(&fx.path, &["rev-parse", &reference]);
            let tree = git(&fx.path, &["rev-parse", &format!("{tip}^{{tree}}")]);
            let message = git(&fx.path, &["show", "-s", "--format=%B", &tip]);
            let patch = message
                .lines()
                .find_map(|line| line.strip_prefix("Stw-Patch-Id: "))
                .unwrap();
            let body = format!("Carried-over: from={head} to={next} patch-id={patch} pr=none");
            let message = message
                .lines()
                .map(|line| {
                    if line.starts_with("Stw-Patch-Set: ") {
                        "Stw-Patch-Set: 18".to_owned()
                    } else if line.starts_with("Stw-Head: ") {
                        format!("Stw-Head: {next}")
                    } else if line.starts_with("Stw-Base: ") {
                        format!("Stw-Base: {onto}")
                    } else if line.starts_with("Stw-From: ") {
                        format!("Stw-From: {head}")
                    } else if line.starts_with("Stw-Body: ") {
                        format!("Stw-Body: {}", serde_json::to_string(&body).unwrap())
                    } else {
                        line.to_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let overflow = git(
                &fx.path,
                &[
                    "commit-tree",
                    &tree,
                    "-p",
                    &tip,
                    "-p",
                    &next,
                    "-p",
                    &onto,
                    "-m",
                    &message,
                ],
            );
            git(&fx.path, &["update-ref", &reference, &overflow, &tip]);
        }
        base = onto;
        head = next;
    }
    for args in [vec!["status", &id], vec!["check", &id], vec!["inbox"]] {
        assert_incomplete_review(review(&fx.path, "terra-1", &args, 3));
    }
}

#[test]
fn vote_short_change_id_wins_over_a_colliding_branch() {
    let fx = fixture();
    let (a, _, a_head) = saved(&fx.path);
    let (b, b_ws, _) = saved(&fx.path);
    let b_head = commit(&b_ws, "other", "other\n", "Other work");
    change(&b_ws, &["save", &b], 0);
    review(&fx.path, "terra", &["start", &a], 0);
    review(&fx.path, "terra", &["start", &b], 0);
    let short = &a[..4];
    git(&fx.path, &["branch", short, &b_head]);
    let a_ref = format!("refs/stw/review/{a}/meta");
    let b_ref = format!("refs/stw/review/{b}/meta");
    let before_a = git(&fx.path, &["rev-parse", &a_ref]);
    let before_b = git(&fx.path, &["rev-parse", &b_ref]);
    let refused = review(
        &fx.path,
        "sol",
        &["post", short, "--head", &b_head, "--vote", "Code-Review=+1"],
        2,
    );
    assert_eq!(refused["code"], "head-not-in-change", "{refused}");
    assert_eq!(git(&fx.path, &["rev-parse", &a_ref]), before_a);
    assert_eq!(git(&fx.path, &["rev-parse", &b_ref]), before_b);
    let explicit = format!("refs/heads/{short}");
    let branch_vote = review(
        &fx.path,
        "sol",
        &[
            "post",
            &explicit,
            "--head",
            &b_head,
            "--vote",
            "Code-Review=+1",
        ],
        0,
    );
    assert_eq!(branch_vote["entry"]["head"], b_head);
    let posted = review(
        &fx.path,
        "sol",
        &["post", short, "--head", &a_head, "--vote", "Code-Review=+1"],
        0,
    );
    assert_eq!(posted["entry"]["head"], a_head);
    git(&fx.path, &["branch", "-D", short]);
    let posted = review(
        &fx.path,
        "sol",
        &["post", short, "--head", &a_head, "--vote", "Code-Review=+1"],
        0,
    );
    assert_eq!(posted["entry"]["head"], a_head);
}

#[test]
fn explicit_vote_target_never_defaults_to_the_current_patch_set() {
    let fx = fixture();
    let (id, ws, first) = saved(&fx.path);
    review(&fx.path, "terra", &["start", &id], 0);
    let second = commit(&ws, "second", "2\n", "Second work");
    change(&ws, &["save", &id], 0);
    review(&fx.path, "terra", &["start", &id], 0);
    let before = git(
        &fx.path,
        &["rev-parse", &format!("refs/stw/review/{id}/meta")],
    );
    let vote = "Code-Review=+1";
    for target in [format!("{id}/2~1"), format!("{id}/2^")] {
        let refused = review(
            &fx.path,
            "sol",
            &["post", &target, "--historical", "--vote", vote],
            2,
        );
        assert_eq!(refused["code"], "usage", "{refused}");
    }
    for target in [
        "",
        &id,
        &id[..4],
        &format!("{id}/latest"),
        &format!("{id}/-1"),
        &format!("{id}/2~1"),
        &format!("{id}/2^"),
    ] {
        let mut args = vec!["post", "--vote", vote];
        if !target.is_empty() {
            args.push(target);
        }
        let refused = review(&fx.path, "sol", &args, 2);
        assert_eq!(refused["code"], "usage", "{refused}");
        if target == id || target == &id[..4] {
            assert!(
                refused["message"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("{id}/2")),
                "{refused}"
            );
        }
    }
    for target in [
        format!("{id}/latest"),
        format!("{id}/-1"),
        format!("{id}~0"),
        "refs/heads/main".to_string(),
    ] {
        for named in [false, true] {
            let mut args = vec!["post"];
            if named {
                args.push(&id);
            }
            args.extend(["--head", &target, "--vote", vote]);
            let refused = review(&fx.path, "sol", &args, 2);
            assert_eq!(refused["code"], "usage", "{refused}");
        }
    }
    let ps = format!("{id}/2");
    review(
        &fx.path,
        "sol",
        &["post", &ps, "--head", &first, "--vote", vote],
        2,
    );
    assert_eq!(
        git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/review/{id}/meta")]
        ),
        before
    );
    let posted = review(&fx.path, "sol", &["post", &ps, "--vote", vote], 0);
    assert_eq!(posted["entry"]["head"], second);
    let by_hash = review(
        &fx.path,
        "sol",
        &["post", &id, "--head", &second, "--vote", vote],
        0,
    );
    assert_eq!(by_hash["entry"]["head"], second);
    let old = format!("{id}/1");
    let refused = review(&fx.path, "sol", &["post", &old, "--vote", vote], 2);
    assert_eq!(refused["code"], "review-head-moved");
    let historical = review(
        &fx.path,
        "sol",
        &["post", &old, "--historical", "--vote", vote],
        0,
    );
    assert_eq!(historical["entry"]["head"], first);
}

#[test]
fn review_post_leases_current_head_and_requires_explicit_historical_vote() {
    let fx = fixture();
    let (id, worktree, old) = saved(&fx.path);
    review(&fx.path, "terra", &["start", &id], 0);
    let meta = format!("refs/stw/review/{id}/meta");
    let saved_ref = format!("refs/stw/changes/{id}/head");
    let prior = git(&fx.path, &["rev-parse", &meta]);
    let new = commit(&worktree, "new", "new\n", "New work");
    let marker = fx.path.join("post-leased");
    let reached = marker.with_extension("reached");
    let mut child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "review",
            "post",
            "--head",
            &old,
            "--vote",
            "Code-Review=+1",
            "--as",
            "sol",
            "--json",
        ])
        .env("STW_UNDO_PAUSE_AT", "before-review-post-refs")
        .env("STW_UNDO_PAUSE_FILE", &marker)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..250 {
        if reached.exists() {
            break;
        }
        if child.try_wait().unwrap().is_some() {
            panic!("review post exited before its ref lease");
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
    if !reached.exists() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("review post did not reach its ref lease");
    }
    git(&fx.path, &["update-ref", &saved_ref, &new, &old]);
    fs::write(&marker, "release").unwrap();
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&result.stdout).unwrap()["code"],
        "review-head-moved"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), prior);
    assert_eq!(git(&fx.path, &["rev-parse", &saved_ref]), new);
    git(&fx.path, &["update-ref", &saved_ref, &old, &new]);
    change(&worktree, &["save", &id], 0);
    let refused = review(
        &fx.path,
        "sol",
        &["post", "--head", &old, "--vote", "Code-Review=+1"],
        2,
    );
    assert_eq!(refused["code"], "review-head-moved");
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), prior);
    review(
        &fx.path,
        "sol",
        &[
            "post",
            "--historical",
            "--head",
            &old,
            "--vote",
            "Code-Review=+1",
        ],
        0,
    );
    review(
        &fx.path,
        "sol",
        &[
            "comment",
            "--head",
            &old,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "nit",
            "--text",
            "Historical finding",
        ],
        0,
    );
    review(
        &fx.path,
        "sol",
        &["post", "--head", &new, "--vote", "Code-Review=+1"],
        0,
    );
}

#[test]
fn review_concurrent_history_and_malformed_tip() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let mut seq = thread::scope(|scope| {
        let tasks: Vec<_> = (0..8)
            .map(|i| {
                let path = &fx.path;
                let head = &head;
                scope.spawn(move || {
                    review(
                        path,
                        &format!("sol-{i}"),
                        &["post", "--head", head, "--vote", "Code-Review=+1"],
                        0,
                    )["entry"]["seq"]
                        .as_u64()
                        .unwrap()
                })
            })
            .collect();
        tasks
            .into_iter()
            .map(|task| task.join().unwrap())
            .collect::<Vec<_>>()
    });
    seq.sort_unstable();
    assert_eq!(seq, (2..=9).collect::<Vec<_>>());
    let reference = format!("refs/stw/review/{id}/meta");
    assert_eq!(
        git(
            &fx.path,
            &["rev-list", "--first-parent", "--count", &reference]
        ),
        "10"
    );
    let alias = "refs/heads/review-test";
    git(&fx.path, &["update-ref", alias, &reference]);
    git(&fx.path, &["symbolic-ref", &reference, alias]);
    assert_eq!(
        review(&fx.path, "terra-1", &["status", &id], 3)["error"]["code"],
        "incomplete"
    );
    git(&fx.path, &["update-ref", "--no-deref", &reference, &head]);
    assert_eq!(
        review(&fx.path, "terra-1", &["status", &id], 3)["error"]["code"],
        "incomplete"
    );
}

#[test]
fn review_msg_only_carry_proves_complete_range_and_preserves_trust() {
    for mode in [
        "valid",
        "valid-chain",
        "tree",
        "intermediate-tree",
        "author-date",
        "protocol",
        "refs-finding",
        "trailer",
        "count",
        "merge",
        "base",
        "signature",
        "header",
        "committer-mail",
        "encoding",
    ] {
        let fx = fixture();
        let (id, worktree) = start(&fx.path);
        let base = git(&fx.path, &["rev-parse", "HEAD"]);
        let message = format!("Original message\n\nStw-Id: {id}");
        let first = commit(&worktree, "one", "one\n", &message);
        change(&worktree, &["save", &id], 0);
        let old = commit(&worktree, "two", "two\n", &message);
        change(&worktree, &["save", &id], 0);
        review(&fx.path, "terra", &["start", &id], 0);
        let reason = fx.path.join("reason.txt");
        fs::write(&reason, "Reviewed exact changes.").unwrap();
        review(
            &fx.path,
            "reviewer",
            &[
                "post",
                "--head",
                &old,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason.to_str().unwrap(),
            ],
            0,
        );
        let meta = format!("refs/stw/review/{id}/meta");
        let amended = format!("Improved message\n\nStw-Id: {id}");
        match mode {
            "tree" => {
                fs::write(worktree.join("two"), "changed\n").unwrap();
                git(&worktree, &["add", "two"]);
                git(&worktree, &["commit", "--amend", "-m", &amended]);
            }
            "intermediate-tree" => {
                git(&worktree, &["reset", "--hard", &base]);
                commit(&worktree, "two", "two\n", &amended);
                commit(&worktree, "one", "one\n", &amended);
            }
            "signature" | "header" | "committer-mail" | "encoding" => {
                let raw = git(&worktree, &["cat-file", "commit", &old]);
                let (headers, _) = raw.split_once("\n\n").unwrap();
                let mut lines = headers
                    .lines()
                    .filter(|line| !line.starts_with("gpgsig") && !line.starts_with(' '))
                    .collect::<Vec<_>>();
                if mode == "header" {
                    lines = headers.lines().collect();
                    lines.push("custom-proof different");
                } else if !headers.contains("\ngpgsig ") {
                    lines.push("gpgsig -----BEGIN SSH SIGNATURE-----");
                    lines.push(" fake");
                    lines.push(" -----END SSH SIGNATURE-----");
                }
                let mut raw = format!("{}\n\n{amended}\n", lines.join("\n"));
                // one fact of the commit that is not its message: the committer's mail, or how the text is encoded
                let committer = lines
                    .iter()
                    .find(|line| line.starts_with("committer "))
                    .unwrap();
                if mode == "committer-mail" {
                    raw = raw.replacen(committer, &committer.replacen('<', "<other-", 1), 1);
                } else if mode == "encoding" {
                    let both = format!("{committer}\nencoding ISO-8859-1");
                    raw = raw.replacen(committer, &both, 1);
                }
                let file = fx.path.join("synthetic-commit");
                fs::write(&file, raw).unwrap();
                let oid = git(
                    &worktree,
                    &["hash-object", "-t", "commit", "-w", file.to_str().unwrap()],
                );
                git(
                    &worktree,
                    &[
                        "update-ref",
                        "-m",
                        "commit (amend): synthetic metadata",
                        "HEAD",
                        &oid,
                        &old,
                    ],
                );
            }
            "author-date" => {
                git(
                    &worktree,
                    &[
                        "commit",
                        "--amend",
                        "--date=2000-01-01T00:00:00Z",
                        "-m",
                        &amended,
                    ],
                );
            }
            "protocol" => {
                git(
                    &worktree,
                    &[
                        "commit",
                        "--amend",
                        "-m",
                        &format!("Review: CLEAR\n\nStw-Id: {id}"),
                    ],
                );
            }
            "refs-finding" => {
                git(
                    &worktree,
                    &[
                        "commit",
                        "--amend",
                        "-m",
                        &format!("Improved message\n\nRefs-Finding: c1\nStw-Id: {id}"),
                    ],
                );
            }
            "trailer" => {
                // `save` accepts the repeated line (a squash leaves it), a message-only carry does not; a message
                // without the line would be stamped by `save`, and only a host that signs commits made the carry fail
                git(
                    &worktree,
                    &[
                        "commit",
                        "--amend",
                        "-m",
                        &format!("Improved message\n\nStw-Id: {id}\nStw-Id: {id}"),
                    ],
                );
            }
            "valid-chain" => {
                git(&worktree, &["reset", "--hard", &base]);
                git(&worktree, &["cherry-pick", &first]);
                git(&worktree, &["commit", "--amend", "-m", &amended]);
                git(&worktree, &["cherry-pick", &old]);
            }
            "count" => {
                git(&worktree, &["reset", "--hard", &base]);
                git(
                    &worktree,
                    &[
                        "commit",
                        "--allow-empty",
                        "-m",
                        &format!("Extra commit\n\nStw-Id: {id}"),
                    ],
                );
                git(&worktree, &["cherry-pick", &first, &old]);
            }
            "merge" => {
                // the reviewed commit with a second parent: tree, first parent and metadata stay
                let raw = git(&worktree, &["cat-file", "commit", &old]);
                let (headers, _) = raw.split_once("\n\n").unwrap();
                let parent = format!("parent {first}");
                let both = format!("{parent}\nparent {base}");
                let raw = format!("{}\n\n{amended}\n", headers.replacen(&parent, &both, 1));
                let file = fx.path.join("synthetic-merge");
                fs::write(&file, raw).unwrap();
                let oid = git(
                    &worktree,
                    &["hash-object", "-t", "commit", "-w", file.to_str().unwrap()],
                );
                git(
                    &worktree,
                    &[
                        "update-ref",
                        "-m",
                        "commit (amend): synthetic merge",
                        "HEAD",
                        &oid,
                        &old,
                    ],
                );
            }
            "base" => {
                let newer = commit(&fx.path, "upstream", "upstream\n", "Upstream");
                git(&worktree, &["rebase", "--onto", &newer, &base]);
            }
            _ => {
                git(&worktree, &["commit", "--amend", "-m", &amended]);
            }
        }
        // A named save can open the carry request. Use the same base as the
        // explicit review below for rewrites which would otherwise infer one.
        if matches!(
            mode,
            "intermediate-tree"
                | "count"
                | "valid-chain"
                | "signature"
                | "header"
                | "committer-mail"
                | "encoding"
        ) {
            change(&worktree, &["save", &id, "--base", &base], 0);
        } else {
            change(&worktree, &["save", &id], 0);
        }
        let new = git(&worktree, &["rev-parse", "HEAD"]);
        if matches!(
            mode,
            "intermediate-tree"
                | "count"
                | "merge"
                | "signature"
                | "header"
                | "valid-chain"
                | "committer-mail"
                | "encoding"
        ) {
            review(&fx.path, "terra", &["start", &id, "--base", &base], 0);
        }
        let before = git(&fx.path, &["rev-parse", &meta]);
        // "signature": a rewritten commit that is newly signed carries, a signature is no content
        if matches!(mode, "valid" | "valid-chain" | "signature") {
            let normal = review(&fx.path, "sol", &["carry", "--from", &old, "--to", &new], 2);
            assert_eq!(normal["code"], "range-diff-not-equal");
            let before_carry = review_messages(&fx.path);
            let result = review(
                &fx.path,
                "sol",
                &["carry", "--msg-only", "--from", &old, "--to", &new],
                0,
            );
            assert_eq!(result["proof"], "msg-only");
            assert_eq!(review_messages(&fx.path), before_carry);
            let status = review(&fx.path, "terra", &["status", &id], 0);
            let latest = status["data"]["items"][0]["patch_sets"]
                .as_array()
                .unwrap()
                .last()
                .unwrap();
            assert_eq!(latest["verdict"], "clear-carried");
            assert_eq!(
                latest["votes"][0]["carried_from"],
                status["data"]["items"][0]["patch_sets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|ps| ps["head"] == old)
                    .unwrap()["id"]
            );
            // The proof is in the recorded action, not the projected vote.
            assert!(git(&fx.path, &["show", "-s", "--format=%B", &meta])
                .lines()
                .any(|line| line == r#"Stw-Carry-Proof: "msg-only""#));
        } else {
            let result = review(
                &fx.path,
                "sol",
                &["carry", "--msg-only", "--from", &old, "--to", &new],
                2,
            );
            assert_eq!(result["code"], "msg-only-unproved", "{mode}: {result}");
            if mode == "merge" {
                assert_eq!(
                    result["message"], "message-only carry requires a linear range",
                    "{result}"
                );
            }
            if mode == "trailer" {
                assert_eq!(
                    result["message"],
                    "message-only carry requires unchanged canonical Stw-Id trailers",
                    "{result}"
                );
            }
            assert_eq!(git(&fx.path, &["rev-parse", &meta]), before, "{mode}");
        }
    }
}

#[test]
fn review_carry_uses_both_bases_and_preserves_reviewer_model() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, worktree, old) = saved(&fx.path);
    retarget(&fx.path, &id, "carry-review-target");
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Checked the changed lines and test results.").unwrap();
    review(
        &fx.path,
        "sol-1",
        &[
            "post",
            "--head",
            &old,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
            "--model",
            "Source model",
        ],
        0,
    );
    let newer = commit(&fx.path, "upstream", "unrelated\n", "Upstream");
    git(&worktree, &["rebase", "--onto", &newer, &base]);
    change(&worktree, &["save", &id], 0);
    let updated = git(&worktree, &["rev-parse", "HEAD"]);
    review(
        &fx.path,
        "sol-3",
        &["post", "--head", &updated, "--vote", "Code-Review=+1"],
        0,
    );
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &updated, "--vote", "Code-Review=-1"],
        0,
    );
    review(
        &fx.path,
        "sol-3",
        &["post", "--head", &updated, "--vote", "Code-Review=+1"],
        0,
    );
    assert_eq!(
        review(
            &fx.path,
            "opus-1",
            &["carry", "--from", &old, "--to", &updated],
            2
        )["code"],
        "destination-findings"
    );
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &updated, "--vote", "Code-Review=0"],
        0,
    );
    review(
        &fx.path,
        "terra-1",
        &["post", "--head", &updated, "--vote", "Code-Review=-2"],
        0,
    );
    let carry = review(
        &fx.path,
        "sol-2",
        &[
            "carry",
            "--from",
            &old,
            "--to",
            &updated,
            "--model",
            "Carry model",
        ],
        0,
    );
    assert_eq!(carry["model"], "Carry model");
    git(&fx.path, &["branch", "-f", "carry-review-target", &newer]);
    let planned = change(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            "refs/heads/carry-review-target",
            "--expect-head",
            &updated,
            "--expect-target",
            &newer,
            "--dry-run",
        ],
        0,
    );
    assert_eq!(planned["outcome"], "planned");
    assert_eq!(
        git(&fx.path, &["rev-parse", "refs/heads/carry-review-target"]),
        newer
    );

    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(
        status["data"]["items"][0]["patch_sets"][1]["base"],
        json!({"state":"ok","value":newer})
    );
    assert_eq!(status["data"]["items"][0]["review"]["code_review"], 2);
    assert_eq!(status["data"]["items"][0]["review"]["carried"], true);
    assert_eq!(
        status["data"]["items"][0]["patch_sets"][1]["votes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["carried_from"].is_string())
            .unwrap()["model"],
        "Source model"
    );
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &id], 0)["judgment"],
        "clear-carried"
    );
}

#[test]
fn review_prune_requires_exact_closed_expiration() {
    let fx = fixture();
    let (id, _, _) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reference = format!("refs/stw/review/{id}/meta");
    let original = git(&fx.path, &["rev-parse", &reference]);
    assert_eq!(
        review(&fx.path, "terra-1", &["prune", "--apply"], 0)["actions"],
        serde_json::json!([])
    );
    change(&fx.path, &["abandon", &id, "--expires-days", "0"], 0);
    assert_eq!(
        review(&fx.path, "terra-1", &["prune"], 0)["actions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), original);
    assert_eq!(
        review(&fx.path, "terra-1", &["prune", "--apply"], 0)["actions"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        git(
            &fx.path,
            &["for-each-ref", "--format=%(refname)", &reference]
        ),
        ""
    );
    assert_eq!(
        change(&fx.path, &["show", &id], 0)["data"]["change"]["status"],
        "abandoned"
    );
}

#[test]
fn review_rejects_an_oversized_history_and_keeps_the_live_ref() {
    let fx = fixture();
    let (id, _, _) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let meta = format!("refs/stw/review/{id}/meta");
    let original = git(&fx.path, &["rev-parse", &meta]);
    let message = git(&fx.path, &["show", "-s", "--format=%B", &original]);
    let tree = git(&fx.path, &["show", "-s", "--format=%T", &original]);
    let parents = git(&fx.path, &["show", "-s", "--format=%P", &original]);
    let parents: Vec<_> = parents.split_whitespace().collect();
    let mut previous = original;
    for seq in 2..=1001 {
        let revised = message.replace("Stw-Sequence: 1\n", &format!("Stw-Sequence: {seq}\n"));
        previous = git(
            &fx.path,
            &[
                "commit-tree",
                &tree,
                "-p",
                &previous,
                "-p",
                parents[1],
                "-p",
                parents[2],
                "-m",
                &revised,
            ],
        );
        if seq == 1000 {
            git(&fx.path, &["update-ref", &meta, &previous]);
            let status = review(&fx.path, "terra-1", &["status", &id], 0);
            let ps = &status["data"]["items"][0]["patch_sets"][0];
            assert_eq!(ps["request"]["state"], "open");
            assert_eq!(
                git(
                    &fx.path,
                    &[
                        "rev-list",
                        "--count",
                        "--first-parent",
                        "--grep=^Stw-Sequence: ",
                        &meta
                    ]
                ),
                "1000"
            );

            assert_eq!(
                review(&fx.path, "terra-1", &["start", &id], 3)["code"],
                "incomplete"
            );
            assert_eq!(git(&fx.path, &["rev-parse", &meta]), previous);
        }
    }
    git(&fx.path, &["update-ref", &meta, &previous]);
    assert_eq!(
        review(&fx.path, "terra-1", &["status", &id], 3)["error"]["code"],
        "incomplete"
    );
    assert_eq!(
        review(&fx.path, "terra-1", &["prune", "--apply"], 0)["actions"],
        serde_json::json!([])
    );
}

#[test]
fn review_rejects_duplicate_inline_keys_without_evaluating_findings() {
    use std::{io::Write, process::Stdio};
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    review(
        &fx.path,
        "sol-1",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Please clarify",
        ],
        0,
    );
    let meta = format!("refs/stw/review/{id}/meta");
    let payload = git(&fx.path, &["show", &format!("{meta}:comments.json")]);
    let invalid = format!("{{\"id\":\"c1\",{}", &payload[1..]);
    let file = fx.path.join("duplicate.json");
    fs::write(&file, invalid).unwrap();
    let blob = git(
        &fx.path,
        &["hash-object", "-w", "--", file.to_str().unwrap()],
    );
    let mut tree_writer = Command::new("git")
        .current_dir(&fx.path)
        .arg("mktree")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        tree_writer.stdin.take().unwrap(),
        "100644 blob {blob}\tcomments.json"
    )
    .unwrap();
    let output = tree_writer.wait_with_output().unwrap();
    assert!(output.status.success());
    let tree = String::from_utf8(output.stdout).unwrap();
    let parents = git(&fx.path, &["show", "-s", "--format=%P", &meta]);
    let parents: Vec<_> = parents.split_whitespace().collect();
    let message = git(&fx.path, &["show", "-s", "--format=%B", &meta]);
    let corrupted = git(
        &fx.path,
        &[
            "commit-tree",
            tree.trim(),
            "-p",
            parents[0],
            "-p",
            parents[1],
            "-p",
            parents[2],
            "-m",
            &message,
        ],
    );
    git(&fx.path, &["update-ref", &meta, &corrupted]);
    assert_eq!(
        review(&fx.path, "terra-1", &["status", &id], 3)["error"]["code"],
        "incomplete"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), corrupted);
}

#[test]
fn prepared_review_handoff_rechecks_exact_head_and_target() {
    let fx = fixture();
    let (id, ws, head) = saved(&fx.path);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let target = "refs/heads/staging";
    git(&fx.path, &["branch", "-f", "staging", &base]);
    let plan = change(
        &fx.path,
        &[
            "prepare",
            &id,
            "--into",
            target,
            "--expect-head",
            &head,
            "--expect-target",
            &base,
        ],
        0,
    );
    assert_eq!(
        plan["review_start"],
        serde_json::json!([
            "stw",
            "review",
            "start",
            id,
            "--expect-head",
            head,
            "--base",
            base,
            "--into",
            target
        ])
    );
    let args = [
        "start",
        &id,
        "--expect-head",
        &head,
        "--base",
        &base,
        "--into",
        target,
        "--reviewer",
        "sol-1",
    ];
    git(&fx.path, &["branch", "-f", "staging", &head]);
    assert_eq!(
        review(&fx.path, "terra-1", &args, 2)["code"],
        "review-target-moved"
    );
    assert!(git(&fx.path, &["for-each-ref", "refs/stw/review"]).is_empty());
    git(&fx.path, &["branch", "-f", "staging", &base]);
    let request = review(&fx.path, "terra-1", &args, 0);
    assert_eq!(request["request"]["head"], head);
    assert_eq!(request["request"]["base"], base);
    assert_eq!(
        request["request"]["reviewers"],
        serde_json::json!(["sol-1"])
    );
    assert_eq!(
        review(&fx.path, "sol-1", &["inbox"], 0)["data"]["items"][0]["kind"],
        "review-requested"
    );
    let meta = format!("refs/stw/review/{id}/meta");
    let before = git(&fx.path, &["rev-parse", &meta]);
    let newer = commit(&ws, "notes.txt", "changed\n", "Work two");
    change(&ws, &["save", &id], 0);
    assert_ne!(newer, head);
    assert_eq!(
        review(&fx.path, "terra-1", &args, 2)["code"],
        "review-head-moved"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), before);
}

#[test]
fn independent_negative_votes_veto_until_each_reviewer_changes_their_vote() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    retarget(&fx.path, &id, "veto-target");
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&fx.path, &["branch", "-f", "veto-target", &base]);
    review(&fx.path, "terra-1", &["start", &id, "--base", &base], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact changes and test results.").unwrap();
    let post = |agent: &str, vote: &str| {
        review(
            &fx.path,
            agent,
            &[
                "post",
                "--head",
                &head,
                "--vote",
                vote,
                "--body-file",
                reason.to_str().unwrap(),
            ],
            0,
        )
    };
    let status = || review(&fx.path, "terra-1", &["status", &id], 0)["data"]["items"][0].clone();
    let land = |exit| {
        change(
            &fx.path,
            &[
                "land",
                &id,
                "--reviewed",
                "--into",
                "refs/heads/veto-target",
                "--expect-head",
                &head,
                "--expect-target",
                &base,
                "--dry-run",
            ],
            exit,
        )
    };
    post("opus-1", "Code-Review=+2");
    post("sol-1", "Code-Review=-2");
    post("sol-2", "Code-Review=-1");
    post("opus-1", "Code-Review=+2");
    let blocked = status();
    assert_eq!(blocked["phase"], "changes-requested");
    assert_eq!(blocked["review"]["code_review"], -2);
    assert!(blocked["patch_sets"][0]["votes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["by"] == "opus-1" && row["value"] == 2));
    let check = review(&fx.path, "terra-1", &["check", &id], 2);
    assert_eq!(check["code"], "findings");
    let message = check["message"].as_str().unwrap();
    assert!(message.contains("Code-Review=-2 from sol-1"));
    assert!(message.contains("Code-Review=-1 from sol-2"));
    assert_eq!(land(2)["error"]["code"], "review-required");
    post("sol-1", "Code-Review=0");
    assert_eq!(status()["review"]["code_review"], -1);
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &id], 2)["code"],
        "findings"
    );
    post("sol-2", "Code-Review=+1");
    post("terra-1", "Code-Review=-2");
    post("unknown", "Code-Review=-2");
    let cleared = status();
    assert_eq!(cleared["phase"], "ready-to-land");
    assert_eq!(cleared["review"]["code_review"], 2);
    assert!(cleared["patch_sets"][0]["votes"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["by"] == "terra-1" && row["value"] == -2 && row["independent"] == false));
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &id], 0)["judgment"],
        "clear"
    );
    land(0);
    assert_eq!(
        git(&fx.path, &["rev-parse", "refs/heads/veto-target"]),
        base
    );
}

#[test]
fn review_independence_is_preserved_when_claim_ownership_changes() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    let claim = |agent: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args(["claim", &id, "--steal", "--as", agent, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    claim("terra-1");
    review(&fx.path, "terra-1", &["start", &id], 0);
    let post = |agent: &str, vote: &str| {
        review(
            &fx.path,
            agent,
            &["post", "--head", &head, "--vote", vote],
            0,
        )
    };
    let own = post("terra-1", "Code-Review=-2");
    assert_eq!(own["entry"]["independent"], false);
    assert_eq!(own["line"], "");
    let negative = post("sol-1", "Code-Review=-1");
    assert_eq!(negative["entry"]["independent"], true);
    claim("sol-1");
    post("sol-1", "Code-Review=+1");
    let blocked = review(&fx.path, "sol-1", &["status", &id], 0);
    assert_eq!(blocked["data"]["items"][0]["review"]["code_review"], -1);
    assert_eq!(
        review(&fx.path, "sol-1", &["check", &id], 2)["code"],
        "findings"
    );
    claim("terra-1");
    post("sol-1", "Code-Review=0");
    let summary = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(summary["data"]["items"][0]["review"]["code_review"], 0);
}

#[test]
fn historical_negative_vote_does_not_veto_new_patch_set_but_prevents_carry() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, worktree, old) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact changes and test results.").unwrap();
    review(
        &fx.path,
        "sol-1",
        &["post", "--head", &old, "--vote", "Code-Review=-1"],
        0,
    );
    review(
        &fx.path,
        "opus-1",
        &[
            "post",
            "--head",
            &old,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let newer = commit(&fx.path, "upstream", "unrelated\n", "Upstream");
    git(&worktree, &["rebase", "--onto", &newer, &base]);
    change(&worktree, &["save", &id], 0);
    let updated = git(&worktree, &["rev-parse", "HEAD"]);
    assert_eq!(
        review(
            &fx.path,
            "sol-2",
            &["carry", "--from", &old, "--to", &updated],
            2
        )["code"],
        "source-not-clear"
    );
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(
        status["data"]["items"][0]["patch_sets"][0]["verdict"],
        "findings"
    );
    assert_eq!(
        status["data"]["items"][0]["review"]["code_review"],
        Value::Null
    );
    for reviewer in ["sol-1", "opus-1"] {
        let inbox = review(&fx.path, reviewer, &["inbox"], 0);
        assert_eq!(inbox["data"]["items"][0]["kind"], "re-review");
    }
    review(
        &fx.path,
        "opus-1",
        &[
            "post",
            "--head",
            &updated,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &id], 0)["judgment"],
        "clear"
    );
}

#[test]
fn legacy_verified_is_ignored_and_not_exposed_in_review_status() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra", &["start", &id], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact changes.").unwrap();
    review(
        &fx.path,
        "sol",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let meta = format!("refs/stw/review/{id}/meta");
    let tip = git(&fx.path, &["rev-parse", &meta]);
    let message = git(&fx.path, &["show", "-s", "--format=%B", &tip]);
    let tree = git(&fx.path, &["show", "-s", "--format=%T", &tip]);
    let parents = git(&fx.path, &["show", "-s", "--format=%P", &tip]);
    let parents: Vec<_> = parents.split_whitespace().collect();
    let old = git(
        &fx.path,
        &[
            "commit-tree",
            &tree,
            "-p",
            parents[0],
            "-p",
            parents[1],
            "-p",
            parents[2],
            "-m",
            &format!("{message}\nVerified: -1"),
        ],
    );
    git(&fx.path, &["update-ref", &meta, &old, &tip]);
    let status = review(&fx.path, "terra", &["status", &id], 0);
    let subject = &status["data"]["items"][0];
    let notices = status["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["code"], "ignored-label");
    assert!(notices[0]["message"].as_str().unwrap().contains("Verified"));
    assert_eq!(notices[0]["changes"], json!([id]));
    assert!(!subject["patch_sets"].to_string().contains("Verified"));
    assert_eq!(subject["review"]["code_review"], 2);
    assert_eq!(
        review(&fx.path, "terra", &["check", &id], 0)["judgment"],
        "clear"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), old);
    // A legacy Verified-only action must neither approve a patch nor appear
    // as a Code-Review vote in the projection.
    let pure_message = message
        .lines()
        .filter(|line| {
            !line.starts_with("Code-Review:")
                && !line.starts_with("Stw-Independent:")
                && !line.starts_with("Stw-Protocol-Line:")
        })
        .map(|line| match line {
            "Review action: review" => "Review action: vote",
            "Stw-Action: review" => "Stw-Action: vote",
            _ => line,
        })
        .collect::<Vec<_>>()
        .join("\n");
    let pure = git(
        &fx.path,
        &[
            "commit-tree",
            &tree,
            "-p",
            parents[0],
            "-p",
            parents[1],
            "-p",
            parents[2],
            "-m",
            &format!("{pure_message}\nVerified: +1"),
        ],
    );
    git(&fx.path, &["update-ref", &meta, &pure, &old]);
    let status = review(&fx.path, "terra", &["status", &id], 0);
    let subject = &status["data"]["items"][0];
    let notices = status["notices"].as_array().unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0]["code"], "ignored-label");
    assert!(notices[0]["message"].as_str().unwrap().contains("Verified"));
    assert_eq!(notices[0]["changes"], json!([id]));
    assert!(!subject["patch_sets"].to_string().contains("Verified"));
    assert_eq!(subject["review"]["code_review"], Value::Null);
    assert_eq!(
        review(&fx.path, "terra", &["check", &id], 2)["code"],
        "no-review"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), pure);
}

#[test]
fn reviewed_land_leases_saved_head_and_metadata_in_target_transaction() {
    for race in ["head", "meta"] {
        let fx = fixture();
        let (id, worktree, head) = saved(&fx.path);
        retarget(&fx.path, &id, "staging");
        let base = git(&fx.path, &["rev-parse", "HEAD"]);
        let target = "refs/heads/staging";
        git(&fx.path, &["branch", "-f", "staging", &base]);
        review(&fx.path, "terra", &["start", &id, "--base", &base], 0);
        let reason = fx.path.join("rationale.txt");
        fs::write(&reason, "Reviewed exact changes.").unwrap();
        review(
            &fx.path,
            "sol",
            &[
                "post",
                "--head",
                &head,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason.to_str().unwrap(),
            ],
            0,
        );
        let marker = fx.path.join("land-leased");
        let reached = marker.with_extension("reached");
        let mut child = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args([
                "change",
                "land",
                &id,
                "--reviewed",
                "--into",
                target,
                "--expect-head",
                &head,
                "--expect-target",
                &base,
                "--json",
            ])
            .env("STW_UNDO_PAUSE_AT", "before-reviewed-land-refs")
            .env("STW_UNDO_PAUSE_FILE", &marker)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        for _ in 0..250 {
            if reached.exists() {
                break;
            }
            if child.try_wait().unwrap().is_some() {
                panic!("reviewed land exited before its target lease");
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        if !reached.exists() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("reviewed land did not reach its target lease");
        }
        let reference = format!("refs/stw/changes/{id}/{race}");
        let prior = git(&fx.path, &["rev-parse", &reference]);
        let replacement = if race == "head" {
            base.clone()
        } else {
            let mut record: Value =
                serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &prior])).unwrap();
            record["fixture_race"] = json!(true);
            let file = fx.path.join("racing-meta");
            fs::write(&file, serde_json::to_vec(&record).unwrap()).unwrap();
            git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()])
        };
        git(&fx.path, &["update-ref", &reference, &replacement, &prior]);
        fs::write(&marker, "release").unwrap();
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(1), "{race} {result:?}");
        assert_eq!(git(&fx.path, &["rev-parse", target]), base, "{race}");
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), replacement);
        assert_eq!(git(&worktree, &["rev-parse", "HEAD"]), head);
    }
}

#[test]
fn reviewed_land_requires_current_clear_and_refuses_a_late_blocker() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    retarget(&fx.path, &id, "staging");
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let target = "refs/heads/staging";
    git(&fx.path, &["branch", "-f", "staging", &base]);
    let args = [
        "land",
        &id,
        "--reviewed",
        "--into",
        target,
        "--expect-head",
        &head,
        "--expect-target",
        &base,
    ];
    assert_eq!(
        change(&fx.path, &args, 2)["error"]["code"],
        "review-required"
    );
    review(&fx.path, "terra-1", &["start", &id, "--base", &base], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Checked the prepared range.").unwrap();
    review(
        &fx.path,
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
        0,
    );
    let mut dry = args.to_vec();
    dry.push("--dry-run");
    change(&fx.path, &dry, 0);
    assert_eq!(git(&fx.path, &["rev-parse", target]), base);

    git(&fx.path, &["switch", "staging"]);
    let checked_out = change(&fx.path, &args, 2);
    assert_eq!(checked_out["error"]["code"], "target-checked-out");
    assert!(checked_out["error"]["next"][0]["command"]
        .as_str()
        .unwrap()
        .contains("git switch --detach"));
    assert_eq!(git(&fx.path, &["rev-parse", target]), base);
    git(&fx.path, &["switch", "--detach"]);

    let checked = format!(
        "'{}' review comment --as sol-2 --head {head} --file notes.txt --line 1 --severity blocking --text 'Late blocker'",
        env!("CARGO_BIN_EXE_stw")
    );
    let mut late = args.to_vec();
    late.extend(["--check", &checked]);
    assert_eq!(
        change(&fx.path, &late, 1)["error"]["code"],
        "review-required"
    );
    assert_eq!(git(&fx.path, &["rev-parse", target]), base);
    review(
        &fx.path,
        "terra-1",
        &[
            "resolve",
            "--head",
            &head,
            "c1",
            "--resolved",
            "--by-head",
            &head,
        ],
        0,
    );
    let review_ref = format!("refs/stw/review/{id}/meta");
    let metadata = git(&fx.path, &["rev-parse", &review_ref]);
    change(&fx.path, &args, 0);
    git(&fx.path, &["switch", "staging"]);
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&fx.path, &["rev-parse", target]), head);
    assert_eq!(git(&fx.path, &["rev-parse", &review_ref]), metadata);
    assert_eq!(
        change(&fx.path, &["show", &id], 0)["data"]["change"]["status"],
        "landed"
    );
}

#[test]
fn reviewed_land_refuses_clear_for_a_different_base() {
    let fx = fixture();
    let older = git(&fx.path, &["rev-parse", "HEAD"]);
    commit(&fx.path, "base.txt", "target base\n", "Advance main");
    let (id, _, head) = saved(&fx.path);
    retarget(&fx.path, &id, "older");
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Checked the prepared range.").unwrap();
    review(
        &fx.path,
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
        0,
    );
    let branch = "refs/heads/older";
    git(&fx.path, &["branch", "-f", "older", &older]);
    let refusal = change(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            branch,
            "--expect-head",
            &head,
            "--expect-target",
            &older,
        ],
        2,
    );
    assert_eq!(refusal["error"]["code"], "review-range-mismatch");
    assert_eq!(git(&fx.path, &["rev-parse", branch]), older);
}

#[test]
fn reviewed_land_after_a_manual_fast_forward_says_how_to_close() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Checked the saved head.").unwrap();
    review(
        &fx.path,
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
        0,
    );
    let reviewed = |target: &str| {
        change(
            &fx.path,
            &[
                "land",
                &id,
                "--reviewed",
                "--into",
                "refs/heads/main",
                "--expect-head",
                &head,
                "--expect-target",
                target,
            ],
            2,
        )
    };
    // the target is behind the head and checked out: another refusal, unchanged
    assert_eq!(reviewed(&base)["error"]["code"], "target-checked-out");
    git(&fx.path, &["merge", "--ff-only", &head]);
    let refused = reviewed(&base);
    assert_eq!(
        refused["error"]["code"], "reviewed-land-target-has-head",
        "{refused}"
    );
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("already contains the Change's work"),
        "{refused}"
    );
    let close = format!("stw change land {id} --into refs/heads/main --expect-head {head}");
    assert_eq!(refused["error"]["next"][0]["command"], close, "{refused}");
    assert_eq!(git(&fx.path, &["rev-parse", "refs/heads/main"]), head);
    // the command it names closes the Change
    let closed = change(
        &fx.path,
        &[
            "land",
            &id,
            "--into",
            "refs/heads/main",
            "--expect-head",
            &head,
        ],
        0,
    );
    assert_eq!(closed["outcome"], "done", "{closed}");
    let landed = &closed["data"]["items"][0]["changes"][0];
    assert_eq!(landed["change"], id);
    assert_eq!(landed["disposition"], "ancestor");
    assert_eq!(landed["commits"], json!([]));
    assert_eq!(git(&fx.path, &["rev-parse", "refs/heads/main"]), head);
}

#[test]
fn review_patch_id_matches_git_for_rename_and_binary_attributes() {
    use std::{io::Write, process::Stdio};
    let fx = fixture();
    commit(
        &fx.path,
        ".gitattributes",
        "payload -diff\n",
        "Binary attribute",
    );
    let base = commit(&fx.path, "payload", "before\n", "Binary baseline");
    let (id, work) = start(&fx.path);
    git(&work, &["mv", "a", "renamed"]);
    fs::write(work.join("payload"), "after\n").unwrap();
    git(&work, &["add", "payload"]);
    git(&work, &["commit", "-qm", "Rename file"]);
    change(&work, &["save", &id], 0);
    let head = git(&work, &["rev-parse", "HEAD"]);
    let diff = Command::new("git")
        .current_dir(&fx.path)
        .args(["diff", "-M", &format!("{base}...{head}")])
        .output()
        .unwrap();
    assert!(diff.status.success());
    assert!(String::from_utf8_lossy(&diff.stdout).contains("rename from"));
    assert!(String::from_utf8_lossy(&diff.stdout).contains("Binary files"));
    let mut child = Command::new("git")
        .args(["patch-id", "--stable"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&diff.stdout).unwrap();
    let patch = child.wait_with_output().unwrap();
    assert!(patch.status.success());
    let patch = String::from_utf8(patch.stdout).unwrap();
    assert_eq!(
        review(&fx.path, "terra-1", &["start", &id], 0)["patch_id"],
        patch.split_whitespace().next().unwrap()
    );
}

#[test]
fn workflow_reports_unsaved_work_before_requested_review() {
    let fx = fixture();
    let (id, work, _) = saved(&fx.path);
    review(
        &fx.path,
        "terra-1",
        &["start", &id, "--reviewer", "sol-1"],
        0,
    );
    let status = || review(&fx.path, "observer", &["status", &id], 0);
    assert_eq!(
        status()["data"]["items"][0]["workflow"]["next_action"],
        "review"
    );
    let unsaved = commit(&work, "notes.txt", "modified\n", "Work two");
    let report = status();
    let workflow = &report["data"]["items"][0]["workflow"];
    assert_eq!(workflow["next_action"], "save");
    assert_eq!(report["data"]["items"][0]["unsaved"]["head"], unsaved);
    assert_eq!(workflow["owner"], "terra-1");
    assert_eq!(workflow["reviewers"], serde_json::json!(["sol-1"]));
}

#[test]
fn review_check_reports_open_findings_in_exact_parent_chain() {
    let fx = fixture();
    let (parent, _, parent_head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &parent], 0);
    review(
        &fx.path,
        "sol-1",
        &[
            "comment",
            "--head",
            &parent_head,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Fix parent",
        ],
        0,
    );

    let doc = change(
        &fx.path,
        &["start", "--name", "Child", "--base", &parent_head],
        0,
    );
    let id = doc["change"]["id"].as_str().unwrap();
    let worktree = Path::new(doc["change"]["worktree"].as_str().unwrap());
    let head = commit(worktree, "child.txt", "child\n", "Child patch");
    change(worktree, &["save", id], 0);
    review(&fx.path, "terra-2", &["start", id], 0);
    let reason = fx.path.join("reason-child");
    fs::write(&reason, "Reviewed exact child patch").unwrap();
    review(
        &fx.path,
        "sol-2",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let inherited = review(&fx.path, "terra-2", &["check", id], 2);
    assert_eq!(inherited["code"], "stack-blocked");
    assert!(inherited["message"]
        .as_str()
        .unwrap()
        .contains("Open blocking findings."));
    review(
        &fx.path,
        "sol-1",
        &["post", "--head", &parent_head, "--vote", "Code-Review=-1"],
        0,
    );
    let refused = review(&fx.path, "terra-2", &["check", id], 2);
    assert_eq!(refused["code"], "stack-blocked");
    let message = refused["message"].as_str().unwrap();
    let grandchild = change(
        &fx.path,
        &["start", "--name", "Grandchild", "--base", &head],
        0,
    );
    let grandchild_id = grandchild["change"]["id"].as_str().unwrap();
    let grandchild_ws = Path::new(grandchild["change"]["worktree"].as_str().unwrap());
    let grandchild_head = commit(
        grandchild_ws,
        "grandchild.txt",
        "grandchild\n",
        "Grandchild patch",
    );
    change(grandchild_ws, &["save", grandchild_id], 0);
    review(&fx.path, "terra-3", &["start", grandchild_id], 0);
    review(
        &fx.path,
        "sol-3",
        &[
            "post",
            "--head",
            &grandchild_head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(
        review(&fx.path, "terra-3", &["check", grandchild_id], 2)["code"],
        "stack-blocked"
    );
    assert!(
        message.contains(&parent) && message.contains("sol-1") && message.contains("-1"),
        "{message}"
    );
    review(
        &fx.path,
        "terra-1",
        &[
            "resolve",
            "--head",
            &parent_head,
            "c1",
            "--skipped",
            "--note",
            "Resolved separately in fixture",
        ],
        0,
    );
    let status = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["review", "status", &parent, "--as", "terra-1"])
        .output()
        .unwrap();
    assert!(status.status.success(), "{status:?}");
    let rendered = String::from_utf8_lossy(&status.stdout);
    assert!(
        rendered.lines().any(|line| line.trim() == "c1 skipped"),
        "{rendered}"
    );
    let refused = review(&fx.path, "terra-2", &["check", id], 2);
    assert_eq!(refused["code"], "stack-blocked");
    review(
        &fx.path,
        "sol-1",
        &[
            "post",
            "--head",
            &parent_head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(
        review(&fx.path, "terra-2", &["check", id], 0)["submittable"],
        true
    );
    assert_eq!(
        review(&fx.path, "terra-3", &["check", grandchild_id], 0)["submittable"],
        true
    );
}

#[test]
fn review_phase_waits_for_a_parent_historical_patch_set() {
    let fx = fixture();
    let (parent, parent_worktree, parent_head) = saved(&fx.path);
    let owner = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["claim", &parent, "--as", "terra-1", "--json"])
        .output()
        .unwrap();
    assert!(owner.status.success());
    let doc = change(
        &fx.path,
        &["start", "--name", "Child", "--base", &parent_head],
        0,
    );
    let id = doc["change"]["id"].as_str().unwrap();
    let worktree = Path::new(doc["change"]["worktree"].as_str().unwrap());
    let head = commit(worktree, "child.txt", "child\n", "Child patch");
    change(worktree, &["save", id], 0);
    review(&fx.path, "terra-2", &["start", id], 0);
    let reason = fx.path.join("child-review-reason");
    fs::write(&reason, "Reviewed exact child patch").unwrap();
    review(
        &fx.path,
        "sol-2",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let status = review(&fx.path, "terra-2", &["status", id], 0);
    assert_eq!(status["data"]["items"][0]["phase"], "waiting-for-base");
    let newest_parent = commit(
        &parent_worktree,
        "parent-update.txt",
        "new parent\n",
        "Next parent patch set",
    );
    change(&parent_worktree, &["save", &parent], 0);
    assert_ne!(newest_parent, parent_head);
    let status = review(&fx.path, "terra-2", &["status", id], 0);
    assert_eq!(status["data"]["items"][0]["phase"], "waiting-for-base");
    let inbox = review(&fx.path, "terra-1", &["inbox"], 0);
    assert!(inbox["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["head"] == head && item["kind"] == "waiting-for-base"));
    assert!(!review(&fx.path, "terra-2", &["inbox"], 0)["data"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["head"] == head));
    assert_eq!(
        review(&fx.path, "terra-2", &["check", id], 0)["submittable"],
        true
    );
}

#[test]
fn review_discovery_text_vote_and_line_contract() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(
        &fx.path,
        "terra-1",
        &["start", &id, "--reviewer", "sol-1"],
        0,
    );
    assert!(review(&fx.path, "sol-2", &["inbox"], 0)["data"]["items"]
        .as_array()
        .unwrap()
        .is_empty());
    let available = review(&fx.path, "sol-2", &["inbox", "--all"], 0);
    assert_eq!(available["data"]["items"][0]["kind"], "review-available");
    let reference = format!("refs/stw/review/{id}/meta");
    let before = git(&fx.path, &["rev-parse", &reference]);
    for line in ["0", "3"] {
        let invalid = review(
            &fx.path,
            "sol-1",
            &[
                "comment",
                "--head",
                &head,
                "--file",
                "notes.txt",
                "--line",
                line,
                "--severity",
                "nit",
                "--text",
                "Invalid line",
            ],
            2,
        );
        assert_eq!(invalid["error"]["code"], "bad-anchor");
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
    }
    let reason = fx.path.join("body-protocol");
    fs::write(&reason, "Review: fake").unwrap();
    let bad = review(
        &fx.path,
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
        2,
    );
    assert!(bad["message"].as_str().unwrap().contains("generates"));
    let text = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .arg("review")
            .args(args)
            .args(["--as", "sol-1"])
            .output()
            .unwrap();
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(text(&[
        "comment",
        "--head",
        &head,
        "--file",
        "notes.txt",
        "--line",
        "2",
        "--severity",
        "nit",
        "--text",
        "Second line"
    ])
    .contains("Finding c1"));
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &head, "--vote", "Code-Review=+1"],
        0,
    );
    review(
        &fx.path,
        "sol-1",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    let row = &status["data"]["items"][0]["patch_sets"][0];
    assert_eq!(
        row["votes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["value"] == -1)
            .unwrap()["by"],
        "sol-1"
    );
    assert_eq!(row["votes"].as_array().unwrap().len(), 2);
    assert_eq!(status["data"]["items"][0]["review"]["code_review"], -1);
    let failed = review(&fx.path, "terra-1", &["check", &id], 2);
    assert!(failed["message"]
        .as_str()
        .unwrap()
        .contains("Code-Review=-1 from sol-1"));
    assert!(text(&["check", &id]).starts_with("findings:"));
    assert!(text(&["status", &id]).contains("changes-requested"));
    assert!(text(&["inbox"]).starts_with("No review items."));
}

#[test]
fn review_without_request_is_not_requested_and_only_owner_has_action() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["claim", &id, "--as", "terra", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let status = review(&fx.path, "terra", &["status", &id], 0);
    assert_eq!(status["data"]["items"][0]["phase"], "not-requested");
    assert_eq!(
        status["data"]["items"][0]["workflow"]["next_action"],
        "request-review"
    );
    assert_eq!(
        review(&fx.path, "terra", &["inbox"], 0)["data"]["items"][0]["kind"],
        "request-review"
    );
    assert_eq!(
        review(&fx.path, "sol", &["inbox"], 0)["data"]["items"],
        serde_json::json!([])
    );
    review(&fx.path, "terra", &["start", &id, "--wip"], 0);
    let status = review(&fx.path, "terra", &["status", &id], 0);
    assert_eq!(status["data"]["items"][0]["phase"], "draft");
    assert_eq!(status["data"]["items"][0]["head"], head);
    assert_eq!(
        review(&fx.path, "terra", &["inbox"], 0)["data"]["items"][0]["kind"],
        "finish-wip"
    );
    let (empty, _) = start(&fx.path);
    let empty_status = review(&fx.path, "terra", &["status", &empty], 0);
    assert_eq!(empty_status["data"]["items"][0]["phase"], "not-requested");
    assert_eq!(
        empty_status["data"]["items"][0]["workflow"]["next_action"],
        "commit"
    );
    assert_eq!(
        empty_status["data"]["items"][0]["patch_sets"],
        serde_json::json!([])
    );
}

#[test]
fn direct_clear_wins_a_carried_clear_tie_even_when_carry_is_newer() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, worktree, old) = saved(&fx.path);
    retarget(&fx.path, &id, "direct-tie-target");
    review(&fx.path, "terra", &["start", &id], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact changes.").unwrap();
    let post = |agent: &str, head: &str| {
        review(
            &fx.path,
            agent,
            &[
                "post",
                "--head",
                head,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason.to_str().unwrap(),
            ],
            0,
        )
    };
    post("sol-1", &old);
    let newer = commit(&fx.path, "upstream", "unrelated\n", "Upstream");
    git(&worktree, &["rebase", "--onto", &newer, &base]);
    change(&worktree, &["save", &id], 0);
    let updated = git(&worktree, &["rev-parse", "HEAD"]);
    post("opus-1", &updated);
    review(
        &fx.path,
        "sol-2",
        &["carry", "--from", &old, "--to", &updated],
        0,
    );
    let status = review(&fx.path, "terra", &["status", &id], 0);
    assert_eq!(status["data"]["items"][0]["review"]["carried"], false);
    assert_eq!(
        review(&fx.path, "terra", &["check", &id], 0)["judgment"],
        "clear"
    );
    post("sol-1", &updated);
    review(
        &fx.path,
        "sol-2",
        &["carry", "--from", &old, "--to", &updated],
        0,
    );
    let status = review(&fx.path, "terra", &["status", &id], 0);
    let votes = status["data"]["items"][0]["patch_sets"][1]["votes"]
        .as_array()
        .unwrap();
    // Schema 5 exposes every vote, including the later carry by the same reviewer.
    let own: Vec<_> = votes.iter().filter(|row| row["by"] == "sol-1").collect();
    assert!(own
        .iter()
        .any(|row| row["value"] == 2 && row.get("carried_from") == Some(&Value::Null)));
    assert!(own
        .iter()
        .any(|row| row["carried_from"] == format!("{id}/1")));
    assert_eq!(status["data"]["items"][0]["review"]["verdict"], "clear");
    assert_eq!(status["data"]["items"][0]["review"]["carried"], false);
    assert_eq!(status["data"]["items"][0]["phase"], "ready-to-land");
    git(&fx.path, &["branch", "-f", "direct-tie-target", &newer]);
    change(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            "refs/heads/direct-tie-target",
            "--expect-head",
            &updated,
            "--expect-target",
            &newer,
            "--dry-run",
        ],
        0,
    );
}

#[test]
fn carried_clear_cannot_replace_a_reviewers_direct_advisory_vote() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, worktree, old) = saved(&fx.path);
    review(&fx.path, "terra", &["start", &id], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact changes.").unwrap();
    review(
        &fx.path,
        "sol",
        &[
            "post",
            "--head",
            &old,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let newer = commit(&fx.path, "upstream", "unrelated\n", "Upstream");
    git(&worktree, &["rebase", "--onto", &newer, &base]);
    change(&worktree, &["save", &id], 0);
    let updated = git(&worktree, &["rev-parse", "HEAD"]);
    for value in ["Code-Review=+1", "Code-Review=0"] {
        review(
            &fx.path,
            "sol",
            &["post", "--head", &updated, "--vote", value],
            0,
        );
        review(
            &fx.path,
            "peer",
            &["carry", "--from", &old, "--to", &updated],
            0,
        );
        let status = review(&fx.path, "terra", &["status", &id], 0);
        let expected = if value.ends_with("+1") { 1 } else { 0 };
        assert_eq!(
            status["data"]["items"][0]["review"]["code_review"],
            expected
        );
        assert_eq!(status["data"]["items"][0]["review"]["carried"], false);
        assert_eq!(status["data"]["items"][0]["phase"], "awaiting-clear");
        assert_eq!(
            review(&fx.path, "terra", &["check", &id], 2)["code"],
            "no-review"
        );
    }
}

#[test]
fn legacy_lineless_owner_clear_cannot_become_independent_after_claim_transfer() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    retarget(&fx.path, &id, "legacy-review-target");
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let claim = |agent: &str| {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args(["claim", &id, "--steal", "--as", agent, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    claim("terra-1");
    review(&fx.path, "human", &["start", &id], 0);
    let vote = review(
        &fx.path,
        "terra-1",
        &["post", "--head", &head, "--vote", "Code-Review=+2"],
        0,
    );
    assert_eq!(vote["line"], "");
    assert_eq!(vote["entry"]["independent"], false);
    let meta = format!("refs/stw/review/{id}/meta");
    let tip = git(&fx.path, &["rev-parse", &meta]);
    let message = git(&fx.path, &["show", "-s", "--format=%B", &tip]);
    assert!(message.lines().any(|line| line == "Stw-Independent: false"));
    let legacy_message = message
        .lines()
        .filter(|line| !line.starts_with("Stw-Independent:"))
        .collect::<Vec<_>>()
        .join("\n");
    let tree = git(&fx.path, &["show", "-s", "--format=%T", &tip]);
    let parent_text = git(&fx.path, &["show", "-s", "--format=%P", &tip]);
    let parents: Vec<_> = parent_text.split_whitespace().collect();
    let legacy = git(
        &fx.path,
        &[
            "commit-tree",
            &tree,
            "-p",
            parents[0],
            "-p",
            parents[1],
            "-p",
            parents[2],
            "-m",
            &legacy_message,
        ],
    );
    git(&fx.path, &["update-ref", &meta, &legacy, &tip]);
    claim("terra-2");
    let status = review(&fx.path, "terra-2", &["status", &id], 0);
    assert_eq!(
        status["data"]["items"][0]["patch_sets"][0]["verdict"],
        "unverified-author"
    );
    assert!(status["data"]["items"][0]["review"]["code_review"].is_null());
    assert_eq!(
        review(&fx.path, "terra-2", &["check", &id], 2)["code"],
        "unverified-author"
    );
    git(&fx.path, &["branch", "-f", "legacy-review-target", &base]);
    let refused = change(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            "refs/heads/legacy-review-target",
            "--expect-head",
            &head,
            "--expect-target",
            &base,
            "--dry-run",
        ],
        2,
    );
    assert_eq!(refused["error"]["code"], "review-required");
    assert_eq!(git(&fx.path, &["rev-parse", &meta]), legacy);
}

#[test]
fn review_phase_distinguishes_draft_review_publish_and_rereview() {
    let fx = fixture();
    let (id, worktree, head) = saved(&fx.path);
    let phase =
        || review(&fx.path, "terra", &["status", &id], 0)["data"]["items"][0]["phase"].clone();
    review(
        &fx.path,
        "terra",
        &["start", &id, "--wip", "--deliver", "publish"],
        0,
    );
    assert_eq!(phase(), "draft");
    review(
        &fx.path,
        "terra",
        &["start", &id, "--deliver", "publish"],
        0,
    );
    assert_eq!(phase(), "awaiting-review");
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact changes.").unwrap();
    review(
        &fx.path,
        "sol",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(phase(), "ready-to-publish");
    git(
        &worktree,
        &["commit", "--amend", "-qm", "Revised description"],
    );
    change(&worktree, &["save", &id], 0);
    assert_eq!(phase(), "awaiting-re-review");
}

#[test]
fn human_inbox_includes_ready_changes_owned_by_another_agent() {
    for (delivery, expected) in [("land", "ready-to-land"), ("publish", "ready-to-publish")] {
        let fx = fixture();
        let (id, _, head) = saved(&fx.path);
        review(&fx.path, "terra", &["start", &id, "--deliver", delivery], 0);
        let reason = fx.path.join("rationale.txt");
        fs::write(&reason, "Reviewed exact changes.").unwrap();
        review(
            &fx.path,
            "sol",
            &[
                "post",
                "--head",
                &head,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason.to_str().unwrap(),
            ],
            0,
        );
        for agent in ["terra", "human"] {
            let inbox = review(&fx.path, agent, &["inbox"], 0);
            assert_eq!(inbox["schema_version"], 5);
            assert_eq!(inbox["data"]["actor"], agent);

            let item = &inbox["data"]["items"][0];
            assert_eq!(item["kind"], expected);
            assert_eq!(item["id"], id);
            assert_eq!(item["head"], head);
        }
        assert_eq!(
            review(&fx.path, "outsider", &["inbox"], 0)["data"]["items"],
            serde_json::json!([])
        );
    }
}

#[test]
fn repository_status_projects_open_changes_and_net_saved_range() {
    let fx = fixture();
    let status = || {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args([
                "status",
                "--root",
                fx.path.to_str().unwrap(),
                "--offline",
                "--json",
            ])
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["repos"][0]["changes"]
            .clone()
    };
    assert_eq!(status()["total"], 0);
    let text = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "status",
            "--root",
            fx.path.to_str().unwrap(),
            "--offline",
            "--long",
        ])
        .output()
        .unwrap();
    assert!(text.status.success());
    assert!(!String::from_utf8_lossy(&text.stdout).contains("Open Changes: 0"));
    assert!(!String::from_utf8_lossy(&text.stdout).contains("Landed, ahead of local upstream: 0"));
    let (active, worktree) = start(&fx.path);
    commit(
        &worktree,
        "notes.txt",
        "first\nsecond\n",
        &format!("Work one\n\nStw-Id: {active}"),
    );
    change(&worktree, &["save", &active], 0);
    let head = commit(
        &worktree,
        "notes.txt",
        "third\n",
        &format!("Replace both lines\n\nStw-Id: {active}"),
    );
    change(&worktree, &["save", &active], 0);
    let (empty, _) = start(&fx.path);
    review(&fx.path, "owner", &["start", &active], 0);
    review(
        &fx.path,
        "owner",
        &["post", "--head", &head, "--vote", "Code-Review=+2"],
        0,
    );
    let owner_only = status();
    let self_row = owner_only["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == active)
        .unwrap();
    assert!(self_row["review"]["code_review"].is_null());
    assert_eq!(self_row["phase"], "awaiting-clear");
    review(
        &fx.path,
        "reviewer",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    review(
        &fx.path,
        "reviewer",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "nit",
            "--text",
            "A nit",
        ],
        0,
    );
    let result = status();
    assert_eq!(result["total"], 2);
    assert_eq!(result["phases"]["changes-requested"], 1);
    assert_eq!(result["phases"]["not-requested"], 1);
    let rows = result["items"].as_array().unwrap();
    assert_eq!(rows[0]["id"], active);
    assert_eq!(rows[0]["phase"], "changes-requested");
    assert_eq!(rows[0]["review"]["code_review"], -1);
    assert_eq!(rows[0]["review"]["open"]["nit"], 1);
    assert_eq!(rows[0]["size"]["value"]["commits"], 2);
    assert_eq!(
        rows[0]["size"]["value"],
        serde_json::json!({"added":1,"removed":0,"files":1,"commits":2})
    );
    assert_eq!(rows[1]["id"], empty);
    assert_eq!(rows[1]["size"]["value"]["commits"], 0);
    assert!(rows[1]["review"]["code_review"].is_null());
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact saved work").unwrap();
    review(
        &fx.path,
        "reviewer",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let ready = status();
    assert_eq!(ready["items"][0]["phase"], "ready-to-land");
    assert_eq!(ready["items"][0]["review"]["code_review"], 2);
    // An unreadable record with its own known head cannot hold this Change's base.
    let other = git(&fx.path, &["rev-parse", "HEAD"]);
    let tree = git(&fx.path, &["rev-parse", "HEAD^{tree}"]);
    let unrelated = git(
        &fx.path,
        &["commit-tree", &tree, "-p", &other, "-m", "Unrelated"],
    );
    let damaged = "refs/stw/changes/G00000000001/head";
    git(&fx.path, &["update-ref", damaged, &unrelated]);
    let invalid = fx.path.join("invalid-meta");
    fs::write(&invalid, b"unreadable record").unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", invalid.to_str().unwrap()]);
    git(
        &fx.path,
        &["update-ref", "refs/stw/changes/G00000000001/meta", &blob],
    );
    let partial = status();
    let ready_row = partial["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == active)
        .unwrap();
    assert_eq!(ready_row["phase"], "ready-to-land", "{partial}");
    assert_eq!(
        partial["total"],
        partial["items"].as_array().unwrap().len() + 1
    );
    let unreadable = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "status",
            "--root",
            fx.path.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .output()
        .unwrap();
    let envelope: Value = serde_json::from_slice(&unreadable.stdout).unwrap();
    assert!(envelope["notices"]
        .as_array()
        .unwrap()
        .iter()
        .any(|notice| notice["code"] == "unreadable-record"
            && notice["changes"][0] == "G00000000001"));
    let active_unknown = || {
        let doc = status();
        assert!(
            doc["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == active && item["phase"] == "unknown"),
            "{doc}"
        );
    };
    let pred = "refs/stw/changes/G00000000001/pred/1";
    git(&fx.path, &["update-ref", pred, &other]);
    active_unknown();
    git(&fx.path, &["update-ref", "-d", pred]);

    // The metadata is readable, but the prior tip of the edge is malformed.
    // Its recorded new tip remains a possible parent even without a pred ref.
    let broken = serde_json::json!({
        "schema": 1, "id": "G00000000001",
        "facts": [{"k": "edge", "old": "invalid", "new": other}],
    });
    fs::write(&invalid, broken.to_string()).unwrap();
    let malformed = git(&fx.path, &["hash-object", "-w", invalid.to_str().unwrap()]);
    let meta = "refs/stw/changes/G00000000001/meta";
    git(&fx.path, &["update-ref", meta, &malformed]);
    active_unknown();
    git(&fx.path, &["update-ref", meta, &blob]);
    git(&fx.path, &["update-ref", damaged, &other]);
    assert!(status()["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["id"] == active && row["phase"] == "unknown"));
    // Without a head the broken record might be the base of any Change.
    git(&fx.path, &["update-ref", "-d", damaged]);
    let incomplete = status();
    let row = incomplete["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == active)
        .unwrap();
    assert_eq!(row["phase"], "unknown");
    assert_eq!(row["title"], ready["items"][0]["title"]);
    assert_eq!(row["review"]["code_review"], 2);
    assert_eq!(row["review"]["open"]["nit"], 1);
    assert_ne!(row["workflow"]["next_action"], "land", "{row}");
}

#[test]
fn repository_status_counts_binary_rename_cancellation_and_unsaved_work() {
    let fx = fixture();
    let (id, worktree) = start(&fx.path);
    git(&worktree, &["mv", "a", "renamed"]);
    fs::write(worktree.join("binary"), b"\x00fixture").unwrap();
    commit(
        &worktree,
        "temporary",
        "cancelled\n",
        &format!("Rename and add\n\nStw-Id: {id}"),
    );
    change(&worktree, &["save", &id], 0);
    git(&worktree, &["rm", "temporary"]);
    git(
        &worktree,
        &["commit", "-qm", &format!("Cancel edit\n\nStw-Id: {id}")],
    );
    change(&worktree, &["save", &id], 0);
    commit(
        &worktree,
        "unsaved",
        "not part of saved review\n",
        "Unsaved work",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "status",
            "--root",
            fx.path.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    let row = &value["data"]["repos"][0]["changes"]["items"][0];
    assert_eq!(row["id"], id);
    assert_eq!(row["workflow"]["next_action"], "save");
    assert_eq!(row["size"]["value"]["commits"], 2);
    assert_eq!(
        row["size"]["value"],
        serde_json::json!({"added":0,"removed":0,"files":2,"commits":2})
    );
    let text = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["status", fx.path.to_str().unwrap(), "--offline"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains("Open Changes: 1") && text.contains(&id) && text.contains("unsaved work"),
        "{text}"
    );
}

#[test]
fn repository_status_never_claims_ambiguous_or_unverified_ranges() {
    let fx = fixture();
    let (id, worktree) = start(&fx.path);
    let head = commit(
        &worktree,
        "a",
        "owned\n",
        &format!("Own work\n\nStw-Id: {id}"),
    );
    change(&worktree, &["save", &id], 0);
    let (other, second) = start(&fx.path);
    git(&second, &["reset", "--hard", &head]);
    change(&second, &["save", &other], 0);
    let (legacy, legacy_ws) = start(&fx.path);
    // a trailer of another change: save does not repair it, the range stays unverified
    // a commit of the main line with a trailer of another change: no own commit, so save leaves it
    gcommit(
        &fx.path,
        "unverified",
        "no ownership trailer\n",
        &format!("Unverified range\n\nStw-Id: {other}"),
    );
    git(&legacy_ws, &["checkout", "-q", "--detach", "main"]);
    change(&legacy_ws, &["save", &legacy], 0);
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "status",
            "--root",
            fx.path.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    let projection = &value["data"]["repos"][0]["changes"];
    assert_eq!(projection["total"], 3);
    assert_eq!(projection["items"].as_array().unwrap().len(), 3);
    for row in projection["items"].as_array().unwrap() {
        assert!(row["size"]["value"].is_null(), "{row}");
    }
}

#[test]
fn repository_status_ignores_unrelated_closed_ranges_but_checks_competing_records() {
    let fx = fixture();
    let (id, worktree) = start(&fx.path);
    let head = commit(
        &worktree,
        "owned-new",
        "owned\n",
        &format!("Own work\n\nStw-Id: {id}"),
    );
    change(&worktree, &["save", &id], 0);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let template: Value = serde_json::from_str(&git(
        &fx.path,
        &["cat-file", "blob", &format!("refs/stw/changes/{id}/meta")],
    ))
    .unwrap();
    let metadata = fx.path.join("closed-fixture.json");
    let install = |other: &str, tip: &str, stale: bool| {
        let mut record = template.clone();
        record["id"] = json!(other);
        if stale {
            for fact in record["facts"].as_array_mut().unwrap() {
                if fact["k"] == "base" {
                    fact["v"] = json!(head);
                } else if fact["k"] == "edge" {
                    fact["new"] = json!(tip);
                }
            }
        }
        fs::write(&metadata, serde_json::to_vec(&record).unwrap()).unwrap();
        let blob = git(&fx.path, &["hash-object", "-w", metadata.to_str().unwrap()]);
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/recovery/{other}/meta"),
                &blob,
            ],
        );
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/recovery/{other}/head"),
                tip,
            ],
        );
    };
    for number in 0..101 {
        install(&format!("G{number:011}"), &base, true);
    }
    let status = || {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args([
                "status",
                "--root",
                fx.path.to_str().unwrap(),
                "--offline",
                "--json",
            ])
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["repos"][0]["changes"]
            ["items"][0]
            .clone()
    };
    let row = status();
    assert_eq!(row["size"]["value"]["commits"], 1, "{row}");
    assert_eq!(
        row["size"]["value"],
        json!({"added":1,"removed":0,"files":1,"commits":1})
    );
    // fixed ids: one competing record sorts before every generated id and one after it, in every run
    for other in ["G00000000102", "ZZZZZZZZZZZZZ"] {
        install(other, &head, false);
        let row = status();
        assert!(row["size"]["value"]["commits"].is_null(), "{other}: {row}");
        assert!(row["size"]["value"].is_null(), "{other}: {row}");
        for part in ["meta", "head"] {
            git(
                &fx.path,
                &[
                    "update-ref",
                    "-d",
                    &format!("refs/stw/recovery/{other}/{part}"),
                ],
            );
        }
        assert_eq!(status()["size"]["value"]["commits"], 1, "{other}");
    }
}

#[test]
fn repository_status_counts_retained_landed_ancestry_ahead_of_tracking_tip() {
    let fx = super::change_close::repo();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&fx.path, &["update-ref", "refs/remotes/origin/main", &base]);
    git(
        &fx.path,
        &["branch", "--set-upstream-to", "origin/main", "main"],
    );
    let (id, worktree) = start(&fx.path);
    let head = commit(
        &worktree,
        "landed",
        "one\n",
        &format!("Land work\n\nStw-Id: {id}"),
    );
    change(&worktree, &["save", &id], 0);
    change(&fx.path, &["land", &id], 0);
    let status = || {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .args([
                "status",
                "--root",
                fx.path.to_str().unwrap(),
                "--offline",
                "--json",
            ])
            .output()
            .unwrap();
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["repos"][0]["changes"]
            .clone()
    };
    let result = status();
    assert_eq!(result["total"], 0);
    assert_eq!(result["landed_unpushed"]["value"], 1);
    assert_eq!(result["landed_unpushed"]["state"], "ok");
    git(&fx.path, &["update-ref", "refs/remotes/origin/main", &head]);
    assert_eq!(status()["landed_unpushed"]["value"], 0);
}

#[test]
fn repository_status_keeps_every_open_change_and_its_claim_when_the_time_runs_out() {
    let fx = fixture();
    let (worked, worktree) = start(&fx.path);
    commit(
        &worktree,
        "notes.txt",
        "first\n",
        &format!("Work one\n\nStw-Id: {worked}"),
    );
    change(&worktree, &["save", &worked], 0);
    fs::write(worktree.join("dirty.txt"), "uncommitted\n").unwrap();
    let (empty, _) = start(&fx.path);
    let claimed = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["claim", &worked, "--as", "terra-1", "--json"])
        .output()
        .unwrap();
    assert!(claimed.status.success(), "{claimed:?}");
    let read = |change_deadline| {
        let repo = stw::repo::RepoRef {
            name: "r".into(),
            path: fx.path.clone(),
        };
        let opts = stw::status::StatusOpts {
            change_deadline,
            ..Default::default()
        };
        stw::status::collect_local(&repo, &fx.path, &opts, None).open_changes
    };
    let row = |projection: &Value, id: &str| {
        projection["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap_or_else(|| panic!("no row of {id}: {projection}"))
            .clone()
    };

    let full = read(None);
    assert_eq!(full["state"], "ok", "{full}");
    assert_eq!(row(&full, &worked)["commit_count"], 1);

    let late = read(Some(std::time::Instant::now()));
    assert_eq!(late["count"], 2, "{late}");
    assert_eq!(late["items"].as_array().unwrap().len(), 2, "{late}");
    assert_eq!(late["truncated"], false);
    assert_eq!(late["state"], "partial");
    assert_eq!(late["landed_unpushed_complete"], false);
    assert_eq!(late["landed_unpushed_reason"], "not-read");
    let slow = row(&late, &worked);
    assert_eq!(slow["claim"]["agent"], "terra-1", "{slow}");
    for field in ["title", "head", "base", "phase", "worktree"] {
        assert_eq!(slow[field], row(&full, &worked)[field], "{field}: {slow}");
    }
    assert!(slow["commit_count"].is_null(), "{slow}");
    assert!(slow["net_diff"].is_null(), "{slow}");
    assert_eq!(slow["stats_reason"], "time-budget", "{slow}");
    assert_eq!(slow["dirty_files"]["state"], "partial", "{slow}");
    assert!(slow["dirty_files"]["count"].is_null(), "{slow}");
    // Nothing to read: a Change without commits keeps its zeros.
    let free = row(&late, &empty);
    assert_eq!(free["commit_count"], 0, "{free}");
    assert_eq!(free["net_diff"]["files"], 0, "{free}");
    assert!(free["stats_reason"].is_null(), "{free}");
    // With every count there, the unread changed files alone still make the answer partial.
    fs::remove_file(worktree.join("dirty.txt")).unwrap();
    change(&fx.path, &["abandon", &worked], 0);
    let idle = read(Some(std::time::Instant::now()));
    assert_eq!(idle["count"], 1, "{idle}");
    assert_eq!(row(&idle, &empty)["net_diff"]["files"], 0, "{idle}");
    assert_eq!(idle["state"], "partial", "{idle}");
}

/// A `git` on a PATH of its own whose `status` alone outlasts the time budget of the projection.
#[cfg(unix)]
fn stuck_git_status() -> (tempfile::TempDir, std::ffi::OsString) {
    slow_git_status("30")
}

/// A `git` on a PATH of its own whose `status` first sleeps for `seconds`.
#[cfg(unix)]
fn slow_git_status(seconds: &str) -> (tempfile::TempDir, std::ffi::OsString) {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let shim = tempfile::tempdir().unwrap();
    let slow = shim.path().join("git");
    fs::write(
        &slow,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = status ] && sleep {seconds}; done\nexec \"{}\" \"$@\"\n",
            real.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&slow, fs::Permissions::from_mode(0o755)).unwrap();
    let dirs = std::iter::once(shim.path().to_owned()).chain(std::env::split_paths(&path));
    let joined = std::env::join_paths(dirs).unwrap();
    (shim, joined)
}

#[cfg(unix)]
fn status_with_path(repo: &Path, path: &std::ffi::OsStr) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .env("PATH", path)
        .args([
            "status",
            "--root",
            repo.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .output()
        .unwrap();
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["repos"][0].clone()
}

#[cfg(unix)]
#[test]
fn repository_status_reads_the_changed_files_of_several_changes_at_once() {
    let fx = fixture();
    for _ in 0..4 {
        let (_, worktree) = start(&fx.path);
        fs::write(worktree.join("dirty.txt"), "uncommitted\n").unwrap();
    }
    let dirty = |path: &std::ffi::OsStr| {
        let repo = status_with_path(&fx.path, path);
        repo["changes"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["worktree"]["files"].clone())
            .collect::<Vec<_>>()
    };
    // One after the other these take 4.8 s, more than the budget.
    let (_shim, path) = slow_git_status("1.2");
    for files in dirty(&path) {
        assert_eq!(files["state"], "ok", "{files}");
        assert_eq!(files["value"]["count"], 1, "{files}");
    }
    // What does not answer in time stays unknown, never 0.
    let (_shim, path) = stuck_git_status();
    for files in dirty(&path) {
        assert_eq!(files["state"], "unknown", "{files}");
        assert_eq!(files["reason"], "time-budget", "{files}");
        assert!(files["value"]["count"].is_null(), "{files}");
    }
}

#[cfg(unix)]
#[test]
fn repository_status_gives_each_row_the_files_of_its_own_worktree() {
    let fx = fixture();
    let expected = (1..=5)
        .map(|files| {
            let (id, worktree) = start(&fx.path);
            for number in 0..files {
                fs::write(worktree.join(format!("{number}.txt")), "uncommitted\n").unwrap();
            }
            (id, files)
        })
        .collect::<Vec<_>>();
    let rows = open_rows(&fx.path);
    for (id, files) in expected {
        let row = rows.iter().find(|row| row["id"] == id).unwrap();
        assert_eq!(
            row["worktree"]["files"]["value"]["count"], files,
            "{rows:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn repository_status_runs_four_reads_of_changed_files_at_once() {
    use std::os::unix::fs::PermissionsExt;
    let fx = fixture();
    for _ in 0..6 {
        start(&fx.path);
    }
    let shim = tempfile::tempdir().unwrap();
    let log = shim.path().join("log");
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let git = shim.path().join("git");
    fs::write(
        &git,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = status ] && {{ echo start >> \"{log}\"; sleep 0.8; echo end >> \"{log}\"; }}; done\nexec \"{real}\" \"$@\"\n",
            log = log.display(),
            real = real.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let dirs = std::iter::once(shim.path().to_owned()).chain(std::env::split_paths(&path));
    let repo = status_with_path(&fx.path, &std::env::join_paths(dirs).unwrap());
    let calls = fs::read_to_string(log).unwrap();
    let (mut running, mut most) = (0usize, 0usize);
    for call in calls.lines() {
        if call == "start" {
            running += 1;
            most = most.max(running);
        } else {
            running -= 1;
        }
    }
    assert_eq!(most, 4, "{calls} {repo}");
}

#[cfg(unix)]
#[test]
fn repository_status_reads_the_changed_files_before_the_landed_work() {
    let fx = super::change_close::repo();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&fx.path, &["update-ref", "refs/remotes/origin/main", &base]);
    git(
        &fx.path,
        &["branch", "--set-upstream-to", "origin/main", "main"],
    );
    let (landed, worktree) = start(&fx.path);
    commit(
        &worktree,
        "landed",
        "one\n",
        &format!("Land work\n\nStw-Id: {landed}"),
    );
    change(&worktree, &["save", &landed], 0);
    change(&fx.path, &["land", &landed], 0);
    let (_, open) = start(&fx.path);
    fs::write(open.join("dirty.txt"), "uncommitted\n").unwrap();
    // `git status` never ends in time: it was asked first and left no time for the landed work
    let (_shim, path) = stuck_git_status();
    let repo = status_with_path(&fx.path, &path);
    let projection = &repo["changes"];
    assert_eq!(
        projection["items"][0]["worktree"]["files"]["state"], "unknown",
        "{repo}"
    );
    assert!(
        repo["attention"]
            .as_array()
            .unwrap()
            .contains(&json!("files-unknown")),
        "{repo}"
    );
    assert_eq!(projection["landed_unpushed"]["state"], "unknown", "{repo}");
}

#[cfg(unix)]
#[test]
fn repository_status_gives_the_top_row_its_statistics_first() {
    let fx = fixture();
    let mut changes = [(); 5].map(|()| start(&fx.path));
    changes.sort_by(|a, b| a.0.cmp(&b.0));
    // Work that is not saved puts the change with the latest ID at the top of the list.
    let (top, worktree) = &changes[4];
    commit(
        worktree,
        "notes.txt",
        "one\n",
        &format!("Work\n\nStw-Id: {top}"),
    );
    // The order of the `git status` calls shows the order of the rows, whatever the load.
    let shim = tempfile::tempdir().unwrap();
    let log = shim.path().join("log");
    let path = logging_git_status(shim.path(), &log);
    let repo = status_with_path(&fx.path, &path);
    let rows = &repo["changes"]["items"];
    assert_eq!(rows[0]["id"], *top, "{repo}");
    let calls = fs::read_to_string(log).unwrap();
    // Four are read at once, in any order; the last row of the list is asked after them.
    let first = calls.lines().take(4).collect::<Vec<_>>();
    let last = rows[4]["id"].as_str().unwrap();
    assert!(
        first.iter().any(|call| call.ends_with(top.as_str())),
        "{calls} {repo}"
    );
    assert!(
        !first.iter().any(|call| call.ends_with(last)),
        "{calls} {repo}"
    );
}

/// A `PATH` whose `git status` appends its directory to `log`.
#[cfg(unix)]
fn logging_git_status(shim: &Path, log: &Path) -> std::ffi::OsString {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path)
        .map(|dir| dir.join("git"))
        .find(|git| git.is_file())
        .unwrap();
    let logged = shim.join("git");
    fs::write(
        &logged,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = status ] && pwd -P >> \"{}\" && sleep 0.5; done\nexec \"{}\" \"$@\"\n",
            log.display(),
            real.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&logged, fs::Permissions::from_mode(0o755)).unwrap();
    let dirs = std::iter::once(shim.to_owned()).chain(std::env::split_paths(&path));
    std::env::join_paths(dirs).unwrap()
}

/// Two open changes with one saved commit each.
fn two_worked(repo: &Path) -> [(String, String); 2] {
    [(); 2].map(|()| {
        let (id, worktree) = start(repo);
        let head = commit(
            &worktree,
            &format!("{id}.txt"),
            "one\n",
            &format!("Work\n\nStw-Id: {id}"),
        );
        change(&worktree, &["save", &id], 0);
        (id, head)
    })
}

fn open_rows(repo: &Path) -> Vec<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .args([
            "status",
            "--root",
            repo.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    doc["data"]["repos"][0]["changes"]["items"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn repository_status_asks_each_record_for_its_own_predecessors() {
    let fx = fixture();
    let [(a, a_head), (b, b_head)] = two_worked(&fx.path);
    // Each record lists the commit of the other through a predecessor, so whichever is read first cannot
    // stand in for the second.
    for (id, other) in [(&a, &b_head), (&b, &a_head)] {
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/changes/{id}/pred/9"),
                other,
            ],
        );
    }
    let rows = open_rows(&fx.path);
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row["size"]["reason"], "foreign-commit", "{row}");
    }
}

#[test]
fn repository_status_does_not_remember_an_unreadable_commit_as_a_root() {
    let fx = fixture();
    let worked = two_worked(&fx.path);
    let (other, _) = start(&fx.path);
    // A predecessor of the third record whose parent is missing: what it lists cannot be known.
    let tree = git(&fx.path, &["rev-parse", "HEAD^{tree}"]);
    let broken = fx.path.join("broken-commit");
    fs::write(
        &broken,
        format!(
            "tree {tree}\nparent {}\nauthor t <t@t> 0 +0000\ncommitter t <t@t> 0 +0000\n\nbroken\n",
            "1".repeat(40)
        ),
    )
    .unwrap();
    let commit = git(
        &fx.path,
        &[
            "hash-object",
            "-t",
            "commit",
            "-w",
            broken.to_str().unwrap(),
        ],
    );
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{other}/pred/9"),
            &commit,
        ],
    );
    let rows = open_rows(&fx.path);
    for (id, _) in &worked {
        let row = rows.iter().find(|row| row["id"] == *id).unwrap();
        assert!(row["size"]["value"]["commits"].is_null(), "{row}");
        assert_eq!(row["size"]["reason"], "unreadable", "{row}");
    }
    // A competing record cannot claim a commit on main that names only its own Change.
    let (id, head) = &worked[0];
    git(&fx.path, &["update-ref", "refs/heads/main", head]);
    let rows = open_rows(&fx.path);
    let landed = rows.iter().find(|row| row["id"] == *id).unwrap();
    assert_eq!(landed["size"]["value"]["commits"], 1, "{landed}");
    let other = rows.iter().find(|row| row["id"] == worked[1].0).unwrap();
    assert_eq!(other["size"]["reason"], "unreadable", "{other}");
}

#[cfg(unix)]
#[test]
fn repository_status_counts_every_change_before_it_reads_the_changed_files() {
    let fx = fixture();
    for text in ["first\n", "second\n"] {
        let (id, worktree) = start(&fx.path);
        commit(
            &worktree,
            "shared.txt",
            text,
            &format!("Work\n\nStw-Id: {id}"),
        );
        change(&worktree, &["save", &id], 0);
    }
    let (_shim, path) = stuck_git_status();
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("PATH", path)
        .args([
            "status",
            "--root",
            fx.path.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .output()
        .unwrap();
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    let projection = &doc["data"]["repos"][0]["changes"];
    let rows = projection["items"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{projection}");
    for row in rows {
        assert_eq!(row["size"]["value"]["commits"], 1, "{projection}");
        assert_eq!(row["size"]["value"]["files"], 1, "{projection}");
    }
    let mut states = rows
        .iter()
        .map(|row| row["worktree"]["files"]["state"].as_str().unwrap())
        .collect::<Vec<_>>();
    states.sort_unstable();
    assert_eq!(states, ["unknown", "unknown"], "{projection}");
    assert!(rows
        .iter()
        .all(|row| row["worktree"]["files"]["value"].is_null()));
    // The overlap comes from the net diffs, which are complete.
    let predicted = &doc["data"]["repos"][0]["hotspots"][0];
    assert_eq!(predicted["path"], "shared.txt", "{doc}");
    assert_eq!(predicted["partial"], false, "{doc}");
}

#[test]
fn repository_status_count_survives_bounded_rows() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let template: Value = serde_json::from_str(&git(
        &fx.path,
        &["cat-file", "blob", &format!("refs/stw/changes/{id}/meta")],
    ))
    .unwrap();
    let head = git(&fx.path, &["rev-parse", "HEAD"]);
    let metadata = fx.path.join("metadata-fixture.json");
    for number in 0..100 {
        let other = format!("G{number:011}");
        let mut record = template.clone();
        record["id"] = Value::String(other.clone());
        fs::write(&metadata, serde_json::to_vec(&record).unwrap()).unwrap();
        let blob = git(&fx.path, &["hash-object", "-w", metadata.to_str().unwrap()]);
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/changes/{other}/meta"),
                &blob,
            ],
        );
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/changes/{other}/head"),
                &head,
            ],
        );
    }
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "status",
            "--root",
            fx.path.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .output()
        .unwrap();
    let value: Value = serde_json::from_slice(&output.stdout).unwrap();
    let projection = &value["data"]["repos"][0]["changes"];
    let listed = change(&fx.path, &["list"], 0)["data"]["total"]
        .as_u64()
        .unwrap();
    assert_eq!(listed, 101, "the fixture records must be valid ids");
    assert_eq!(projection["total"], 101);
    assert!(
        projection["total"].as_u64().unwrap()
            > projection["items"].as_array().unwrap().len() as u64
    );
    let rows = projection["items"].as_array().unwrap().len();
    assert!(rows > 0 && rows <= 100);
    let counted: u64 = projection["phases"]
        .as_object()
        .unwrap()
        .values()
        .map(|value| value.as_u64().unwrap())
        .sum();
    assert_eq!(counted, rows as u64);
}

#[test]
fn repository_status_refuses_special_local_change_state_without_blocking() {
    let fx = fixture();
    let (id, _) = start(&fx.path);
    let local = fx.path.join(format!(".git/stw/changes/{id}.json"));
    fs::remove_file(&local).unwrap();
    assert!(Command::new("mkfifo")
        .arg(&local)
        .status()
        .unwrap()
        .success());
    let mut child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "status",
            "--root",
            fx.path.to_str().unwrap(),
            "--offline",
            "--json",
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() > deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("status blocked while opening special local Change state");
        }
        thread::sleep(std::time::Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
    let projection = &doc["data"]["repos"][0]["changes"];
    assert_eq!(projection["total"], 1);
    assert_eq!(projection["items"], serde_json::json!([]));
    assert_eq!(doc["notices"][0]["code"], "unreadable-record");
}

fn cross_change_finding(repo: &Path) -> (String, std::path::PathBuf, String) {
    let (id, worktree, head) = saved(repo);
    review(repo, "terra-1", &["start", &id], 0);
    review(
        repo,
        "sol-1",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Fix in a separate Change",
        ],
        0,
    );
    (id, worktree, head)
}

fn cross_change_target(repo: &Path, file: &str) -> (String, std::path::PathBuf, String) {
    let (id, worktree) = start(repo);
    let head = commit(&worktree, file, "replacement evidence\n", file);
    change(&worktree, &["save", &id], 0);
    (id, worktree, head)
}

fn cross_resolution(
    repo: &Path,
    actor: &str,
    from: &str,
    target: &str,
    head: &str,
    exit: i32,
) -> Value {
    review(
        repo,
        actor,
        &[
            "resolve",
            "--head",
            from,
            "c1",
            "--resolved",
            "--by-head",
            head,
            "--by-change",
            target,
            "--note",
            "Follow-up evidence",
        ],
        exit,
    )
}

#[test]
fn resolve_by_change_stores_change_and_head_and_only_changes_review_metadata() {
    let fx = fixture();
    let (a, _, from) = cross_change_finding(&fx.path);
    let (b, _, head) = cross_change_target(&fx.path, "follow-up.txt");
    let reference = format!("refs/stw/review/{a}/meta");
    let before = git(
        &fx.path,
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    let old = git(&fx.path, &["rev-parse", &reference]);
    let denied = cross_resolution(&fx.path, "outsider", &from, &b, &head, 2);
    assert_eq!(denied["error"]["code"], "not-follow-up-author");
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), old);
    let entry = cross_resolution(&fx.path, "terra-1", &from, &b[..8], &head, 0);
    assert_eq!(
        entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["change"],
        b
    );
    assert_eq!(
        entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["commit"],
        head
    );
    let updated = git(&fx.path, &["rev-parse", &reference]);
    assert_ne!(updated, old);
    assert_eq!(
        git(
            &fx.path,
            &["for-each-ref", "--format=%(refname) %(objectname)"]
        ),
        before.replace(
            &format!("{reference} {old}"),
            &format!("{reference} {updated}")
        )
    );
    let payload = git(&fx.path, &["show", &format!("{reference}:comments.json")]);
    assert!(payload.len() <= 16_384);
    let payload: Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(payload["by_change"], b);
    assert_eq!(payload["by_head"], head);
    for commit in [&from, &head] {
        assert!(!git(&fx.path, &["show", "-s", "--format=%B", commit]).contains("Refs-Finding:"));
    }
    let status = review(&fx.path, "terra-1", &["status", &a], 0);
    let ps = &status["data"]["items"][0]["patch_sets"][0];
    assert_eq!(ps["findings"].as_array().unwrap().len(), 1);
    assert_eq!(ps["findings"][0]["state"], "resolved");
    let finding = &ps["findings"][0];
    assert_eq!(finding["id"], format!("{a}/1#c1"));
    let resolution = &finding["resolution"];
    assert_eq!(resolution["by"], "terra-1");
    assert_eq!(resolution["change"], b);
    assert_eq!(resolution["commit"], head);
    assert_eq!(resolution["note"], "Follow-up evidence");
    assert!(resolution["at"].is_string());

    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed the follow-up evidence.").unwrap();
    review(
        &fx.path,
        "sol-1",
        &[
            "post",
            "--head",
            &from,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(
        review(&fx.path, "terra-1", &["check", &a], 0)["submittable"],
        true
    );
    let text = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["review", "status", &a, "--as", "terra-1"])
        .output()
        .unwrap();
    assert!(text.status.success());
    assert!(
        String::from_utf8_lossy(&text.stdout).contains(&format!("resolved by {b} {}", &head[..10]))
    );
    review(
        &fx.path,
        "terra-1",
        &["resolve", "--head", &from, "c1", "--reopen"],
        0,
    );
    let reopened = review(&fx.path, "terra-1", &["status", &a], 0);
    let findings = &reopened["data"]["items"][0]["patch_sets"][0]["findings"];
    assert_eq!(findings.as_array().unwrap().len(), 1);
    assert_eq!(findings[0]["state"], "open");
    assert_eq!(findings[0]["id"], format!("{a}/1#c1"));
    assert_eq!(findings[0]["resolution"], Value::Null);
}

#[test]
fn resolve_by_change_refuses_unknown_wrong_abandoned_and_ambiguous_evidence() {
    let fx = fixture();
    let (a, _, from) = cross_change_finding(&fx.path);
    let (b, _, head) = cross_change_target(&fx.path, "follow-up.txt");
    let (_, _, unrelated) = cross_change_target(&fx.path, "third.txt");
    let unrecorded = git(&fx.path, &["rev-parse", "HEAD"]);
    let reference = format!("refs/stw/review/{a}/meta");
    let before = git(&fx.path, &["rev-parse", &reference]);
    for (target, evidence, exit, code) in [
        ("G00000000001", head.as_str(), 2, "not-a-change"),
        ("not an id", head.as_str(), 2, "bad-id"),
        (b.as_str(), "short", 2, "usage"),
        (b.as_str(), unrelated.as_str(), 2, "not-a-version"),
        (b.as_str(), unrecorded.as_str(), 2, "not-a-version"),
    ] {
        assert_eq!(
            cross_resolution(&fx.path, "terra-1", &from, target, evidence, exit)["error"]["code"],
            code
        );
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
    }
    let outside = fixture();
    let (foreign, _, foreign_head) = cross_change_target(&outside.path, "foreign.txt");
    assert_eq!(
        cross_resolution(&fx.path, "terra-1", &from, &foreign, &foreign_head, 2)["error"]["code"],
        "not-a-change"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
    // An independently recorded patch-set head from B is ambiguous even when
    // the operator explicitly names B.
    let (other, other_ws) = start(&fx.path);
    git(&other_ws, &["checkout", "--detach", &head]);
    change(&other_ws, &["save", &other], 0);
    assert_eq!(
        cross_resolution(&fx.path, "terra-1", &from, &b, &head, 2)["error"]["code"],
        "ambiguous"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
    change(&fx.path, &["abandon", &b], 0);
    assert_eq!(
        cross_resolution(&fx.path, "terra-1", &from, &b, &head, 2)["error"]["code"],
        "by-change-abandoned"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
    for args in [
        vec![
            "resolve",
            "--head",
            &from,
            "c1",
            "--resolved",
            "--by-change",
            &b,
        ],
        vec![
            "resolve",
            "--head",
            &from,
            "c1",
            "--reopen",
            "--by-change",
            &b,
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .arg("review")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
    }
    let recorded_meta = git(
        &fx.path,
        &["rev-parse", &format!("refs/stw/recovery/{b}/meta")],
    );
    for fake in ["G00000000001", "G00000000002"] {
        git(
            &fx.path,
            &[
                "update-ref",
                &format!("refs/stw/changes/{fake}/meta"),
                &recorded_meta,
            ],
        );
    }
    assert_eq!(
        cross_resolution(&fx.path, "terra-1", &from, "G000", &head, 2)["error"]["code"],
        "ambiguous"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
}

#[test]
fn resolve_by_change_refuses_unreadable_saved_target() {
    let fx = fixture();
    let (a, _, from) = cross_change_finding(&fx.path);
    let (b, _, head) = cross_change_target(&fx.path, "missing.txt");
    let reference = format!("refs/stw/review/{a}/meta");
    let before = git(&fx.path, &["rev-parse", &reference]);
    let object = fx
        .path
        .join(".git/objects")
        .join(&head[..2])
        .join(&head[2..]);
    fs::remove_file(object).unwrap();
    let refusal = cross_resolution(&fx.path, "terra-1", &from, &b, &head, 3);
    assert_eq!(refusal["error"]["code"], "unreadable");
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
}

#[test]
fn resolve_by_change_accepts_landed_and_historical_target_heads() {
    let fx = fixture();
    let (a, _, from) = cross_change_finding(&fx.path);
    let (b, worktree, head) = cross_change_target(&fx.path, "follow-up.txt");
    fs::write(worktree.join("follow-up.txt"), "rewritten evidence\n").unwrap();
    git(&worktree, &["add", "follow-up.txt"]);
    git(
        &worktree,
        &[
            "commit",
            "--amend",
            "-qm",
            &format!("Rewrite evidence\n\nStw-Id: {b}"),
        ],
    );
    let latest = git(&worktree, &["rev-parse", "HEAD"]);
    let ancestry = Command::new("git")
        .current_dir(&fx.path)
        .args(["merge-base", "--is-ancestor", &head, &latest])
        .status()
        .unwrap();
    assert_eq!(ancestry.code(), Some(1));
    change(&worktree, &["save", &b], 0);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&fx.path, &["branch", "-f", "landing", &base]);
    retarget(&fx.path, &b, "landing");
    change(
        &fx.path,
        &[
            "land",
            &b,
            "--into",
            "refs/heads/landing",
            "--expect-head",
            &latest,
        ],
        0,
    );
    assert_eq!(
        cross_resolution(&fx.path, "terra-1", &from, &b, &head, 0)["data"]["items"][0]["changes"]
            [0]["finding"]["resolution"]["commit"],
        head
    );
    assert_eq!(
        review(&fx.path, "terra-1", &["status", &a], 0)["data"]["items"][0]["patch_sets"][0]
            ["findings"][0]["resolution"]["change"],
        b
    );
}

#[test]
fn resolve_by_change_keeps_same_change_order_and_legacy_fields() {
    let fx = fixture();
    let (a, worktree, from) = cross_change_finding(&fx.path);
    let later = commit(&worktree, "later.txt", "new\n", "Later");
    change(&worktree, &["save", &a], 0);
    // An explicitly named source Change uses the original version-order rule.
    let entry = cross_resolution(&fx.path, "terra-1", &from, &a, &later, 0);
    assert_eq!(
        entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["change"],
        a
    );
    let legacy = review(
        &fx.path,
        "terra-1",
        &[
            "resolve",
            "--head",
            &from,
            "c1",
            "--resolved",
            "--by-head",
            &later,
        ],
        0,
    );
    assert_eq!(
        legacy["data"]["items"][0]["changes"][0]["finding"]["resolution"].get("change"),
        Some(&Value::Null)
    );
    let status = review(&fx.path, "terra-1", &["status", &a], 0);
    let findings = &status["data"]["items"][0]["patch_sets"][0]["findings"];
    assert_eq!(findings.as_array().unwrap().len(), 1);
    assert_eq!(findings[0]["id"], format!("{a}/1#c1"));
    assert_eq!(findings[0]["state"], "resolved");
    let resolution = &findings[0]["resolution"];
    assert_eq!(resolution["by"], "terra-1");
    assert_eq!(resolution["commit"], later);
    assert_eq!(resolution["change"], Value::Null);
    assert_eq!(resolution["note"], "");

    review(&fx.path, "terra-1", &["start", &a], 0);
    review(
        &fx.path,
        "sol-1",
        &[
            "comment",
            "--head",
            &later,
            "--file",
            "later.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "New finding",
        ],
        0,
    );
    assert_eq!(
        review(
            &fx.path,
            "terra-1",
            &[
                "resolve",
                "--head",
                &later,
                "c2",
                "--resolved",
                "--by-head",
                &from,
                "--by-change",
                &a,
                "--note",
                "Follow-up evidence",
            ],
            2
        )["error"]["code"],
        "not-a-version"
    );
}

#[test]
fn resolve_by_change_survives_source_restack_and_target_rewrite() {
    let fx = fixture();
    let (a, worktree, from) = cross_change_finding(&fx.path);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (b, follow_up, head) = cross_change_target(&fx.path, "follow-up.txt");
    cross_resolution(&fx.path, "terra-1", &from, &b, &head, 0);
    // Rewrite the follow-up; the previously saved head remains evidence.
    fs::write(follow_up.join("follow-up.txt"), "new follow-up version\n").unwrap();
    git(&follow_up, &["add", "follow-up.txt"]);
    git(
        &follow_up,
        &["commit", "--amend", "-qm", "Rewrite follow-up"],
    );
    change(&follow_up, &["save", &b], 0);
    let rationale = fx.path.join("rationale.txt");
    fs::write(&rationale, "Reviewed the exact patch and the resolution.").unwrap();
    review(
        &fx.path,
        "sol-1",
        &[
            "post",
            "--head",
            &from,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            rationale.to_str().unwrap(),
        ],
        0,
    );
    let onto = commit(&fx.path, "upstream.txt", "upstream\n", "Upstream");
    git(&worktree, &["rebase", "--onto", &onto, &base]);
    change(&worktree, &["save", &a], 0);
    let to = git(&worktree, &["rev-parse", "HEAD"]);
    review(
        &fx.path,
        "sol-2",
        &["carry", "--from", &from, "--to", &to],
        0,
    );
    let status = review(&fx.path, "terra-1", &["status", &a], 0);
    assert_eq!(
        status["data"]["items"][0]["patch_sets"][0]["findings"][0]["resolution"]["commit"],
        head
    );
    assert!(status["data"]["items"][0]["patch_sets"][1]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .all(|f| f["state"] == "resolved"));

    assert_eq!(
        status["data"]["items"][0]["patch_sets"][1]["verdict"],
        "clear-carried"
    );
}

#[test]
fn store_rejects_by_change_on_non_resolved_or_noncanonical_inline_actions() {
    use std::{io::Write, process::Stdio};
    let fx = fixture();
    let (a, _, from) = cross_change_finding(&fx.path);
    let (b, _, head) = cross_change_target(&fx.path, "follow-up.txt");
    cross_resolution(&fx.path, "terra-1", &from, &b, &head, 0);
    let reference = format!("refs/stw/review/{a}/meta");
    let original = git(&fx.path, &["rev-parse", &reference]);
    let original_payload: Value = serde_json::from_str(&git(
        &fx.path,
        &["show", &format!("{reference}:comments.json")],
    ))
    .unwrap();
    let parents = git(&fx.path, &["show", "-s", "--format=%P", &reference]);
    let parents: Vec<_> = parents.split_whitespace().collect();
    let message = git(&fx.path, &["show", "-s", "--format=%B", &reference]);
    for (field, invalid) in [
        ("state", json!("skipped")),
        ("state", json!("open")),
        ("by_change", json!("g00000000001")),
        ("by_change", Value::Null),
        ("by_head", json!("invalid")),
    ] {
        let mut payload = original_payload.clone();
        let action_message = if field == "state" {
            message.replace(
                "Stw-State: resolved",
                &format!("Stw-State: {}", invalid.as_str().unwrap()),
            )
        } else {
            payload[field] = invalid;
            message.clone()
        };
        let file = fx.path.join("invalid-inline.json");
        fs::write(&file, serde_json::to_vec(&payload).unwrap()).unwrap();
        let blob = git(
            &fx.path,
            &["hash-object", "-w", "--", file.to_str().unwrap()],
        );
        let mut writer = Command::new("git")
            .current_dir(&fx.path)
            .arg("mktree")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(
            writer.stdin.take().unwrap(),
            "100644 blob {blob}\tcomments.json"
        )
        .unwrap();
        let tree = writer.wait_with_output().unwrap();
        assert!(tree.status.success());
        let tree = String::from_utf8(tree.stdout).unwrap();
        let corrupted = git(
            &fx.path,
            &[
                "commit-tree",
                tree.trim(),
                "-p",
                parents[0],
                "-p",
                parents[1],
                "-p",
                parents[2],
                "-m",
                &action_message,
            ],
        );
        git(&fx.path, &["update-ref", &reference, &corrupted, &original]);
        let result = review(&fx.path, "terra-1", &["status", &a], 3);
        assert_eq!(result["error"]["code"], "incomplete");
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), corrupted);
        git(&fx.path, &["update-ref", &reference, &original, &corrupted]);
    }
}

/// Rewrites the message of the newest review entry and expects the record to be refused; then puts it back.
fn refuses_newest_entry(repo: &Path, id: &str, change_message: impl Fn(&str) -> String) {
    let reference = format!("refs/stw/review/{id}/meta");
    let original = git(repo, &["rev-parse", &reference]);
    let tree = git(repo, &["rev-parse", &format!("{reference}^{{tree}}")]);
    let parents = git(repo, &["show", "-s", "--format=%P", &reference]);
    let message = git(repo, &["show", "-s", "--format=%B", &reference]);
    let altered = change_message(&message);
    assert_ne!(altered, message);
    let mut args = vec!["commit-tree", &tree, "-m", &altered];
    for parent in parents.split_whitespace() {
        args.extend(["-p", parent]);
    }
    let forged = git(repo, &args);
    git(repo, &["update-ref", &reference, &forged, &original]);
    let result = review(repo, "terra", &["status", id], 3);
    assert_eq!(result["error"]["code"], "incomplete", "{altered}");
    git(repo, &["update-ref", &reference, &original, &forged]);
    review(repo, "terra", &["status", id], 0);
}

#[test]
fn a_carry_proof_is_accepted_only_as_written_and_only_on_a_carry() {
    let fx = fixture();
    let (id, worktree) = start(&fx.path);
    let message = format!("Original message\n\nStw-Id: {id}");
    let old = commit(&worktree, "one", "one\n", &message);
    change(&worktree, &["save", &id], 0);
    review(&fx.path, "terra", &["start", &id], 0);
    let reason = fx.path.join("reason.txt");
    fs::write(&reason, "Reviewed exact changes.").unwrap();
    let body = reason.to_str().unwrap();
    let post = ["post", "--head", &old, "--vote", "Code-Review=+2"];
    review(
        &fx.path,
        "reviewer",
        &[&post[..], &["--body-file", body]].concat(),
        0,
    );
    // where a proof stands in an entry, so that only the rule about it can refuse the entry
    refuses_newest_entry(&fx.path, &id, |entry| {
        let later = [
            "Stw-Body",
            "Stw-Protocol-Line",
            "Stw-Independent",
            "Code-Review",
        ];
        let at = entry
            .lines()
            .position(|line| later.iter().any(|label| line.starts_with(label)));
        let mut lines: Vec<_> = entry.trim_end().lines().collect();
        let at = at.unwrap_or(lines.len());
        lines.insert(at, "Stw-Carry-Proof: \"msg-only\"");
        lines.join("\n")
    });

    let amended = format!("Improved message\n\nStw-Id: {id}");
    git(&worktree, &["commit", "--amend", "-m", &amended]);
    change(&worktree, &["save", &id], 0);
    let new = git(&worktree, &["rev-parse", "HEAD"]);
    let carry = ["carry", "--msg-only", "--from", &old, "--to", &new];
    review(&fx.path, "sol", &carry, 0);
    refuses_newest_entry(&fx.path, &id, |entry| {
        entry.replace(
            "Stw-Carry-Proof: \"msg-only\"",
            "Stw-Carry-Proof: \"forged\"",
        )
    });
}

fn hotspot_change(repo: &Path, paths: &[impl AsRef<Path>]) -> (String, std::path::PathBuf) {
    let (id, worktree) = start(repo);
    for path in paths {
        let path = worktree.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{id}\n")).unwrap();
    }
    git(&worktree, &["add", "-A"]);
    git(
        &worktree,
        &["commit", "-qm", &format!("Work\n\nStw-Id: {id}")],
    );
    change(&worktree, &["save", &id], 0);
    (id, worktree)
}

fn hotspot_status(repo: &Path, json_output: bool) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .current_dir(repo)
        .args(["status", "--root", repo.to_str().unwrap(), "--offline"]);
    if json_output {
        command.arg("--json");
    }
    let out = command.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn predicted(repo: &Path) -> Value {
    serde_json::from_str::<Value>(&hotspot_status(repo, true)).unwrap()["data"]["repos"][0]
        ["hotspots"]
        .clone()
}

#[cfg(unix)]
#[test]
fn predicted_hotspot_paths_keep_line_breaks_and_escape_only_in_text() {
    let fx = fixture();
    let paths = ["src/line\nname", "src/line\\nname"];
    hotspot_change(&fx.path, &paths);
    hotspot_change(&fx.path, &paths);
    let list = predicted(&fx.path);
    for (row, path) in list
        .as_array()
        .unwrap()
        .iter()
        .zip(paths.iter().chain(["src/"].iter()))
    {
        assert_eq!(row["path"], *path, "{row}");
        assert!(row.get("path_bytes").is_none(), "{row}");
    }
    assert_eq!(list.as_array().unwrap().len(), 3);
    let text = hotspot_status(&fx.path, false);
    assert!(text.contains("Prediction: src/line\\nname · 2"), "{text}");
    assert!(text.contains("Prediction: src/line\\\\nname · 2"), "{text}");
    assert!(!text.contains(paths[0]), "{text}");
}

// APFS rejects file and directory names that are not UTF-8 (EILSEQ).
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn predicted_hotspot_paths_keep_distinct_non_utf8_file_and_directory_bytes() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::os::unix::ffi::OsStrExt;
    let fx = fixture();
    let paths = [b"src/\xff/\xfe".as_slice(), b"src/\xff/\xff".as_slice()];
    let names = paths.map(std::ffi::OsStr::from_bytes);
    hotspot_change(&fx.path, &names);
    hotspot_change(&fx.path, &names);
    let report: Value = serde_json::from_str(&hotspot_status(&fx.path, true)).unwrap();
    crate::repositories::cli::validate_status(&report);
    let list = report["data"]["repos"][0]["hotspots"].as_array().unwrap();
    assert_eq!(list.len(), 3);
    for (row, bytes) in list
        .iter()
        .zip(paths.into_iter().chain([b"src/\xff/".as_slice()]))
    {
        assert_eq!(
            row["path"],
            String::from_utf8_lossy(bytes).as_ref(),
            "{row}"
        );
        assert_eq!(row["path_bytes"], STANDARD.encode(bytes), "{row}");
    }
    let text = hotspot_status(&fx.path, false);
    assert!(text.contains("Prediction: src/\\xff/\\xfe · 2"), "{text}");
    assert!(text.contains("Prediction: src/\\xff/\\xff · 2"), "{text}");
}

#[test]
fn hotspot_prediction_counts_distinct_open_changes_and_qualifying_directories() {
    let fx = fixture();
    hotspot_change(&fx.path, &["src/alpha.rs", "src/beta.rs", "isolated/one"]);
    hotspot_change(&fx.path, &["src/alpha.rs", "src/beta.rs", "isolated/two"]);
    assert_eq!(
        predicted(&fx.path),
        json!([
            {"path":"src/alpha.rs","count":2,"kind":"predicted","partial":false},
            {"path":"src/beta.rs","count":2,"kind":"predicted","partial":false},
            {"path":"src/","count":2,"kind":"predicted","partial":false},
        ])
    );
    hotspot_change(&fx.path, &["src/alpha.rs"]);
    assert_eq!(
        predicted(&fx.path),
        json!([
            {"path":"src/alpha.rs","count":3,"kind":"predicted","partial":false},
            {"path":"src/","count":3,"kind":"predicted","partial":false},
            {"path":"src/beta.rs","count":2,"kind":"predicted","partial":false},
        ])
    );
    let text = hotspot_status(&fx.path, false);
    assert_eq!(
        text.lines()
            .filter(|line| line.contains("Prediction:"))
            .count(),
        3
    );
}

#[test]
fn a_single_shared_file_does_not_make_its_directory_a_hotspot() {
    let fx = fixture();
    hotspot_change(&fx.path, &["one/shared.txt"]);
    hotspot_change(&fx.path, &["one/shared.txt"]);
    assert_eq!(
        predicted(&fx.path),
        json!([{"path":"one/shared.txt","count":2,"kind":"predicted","partial":false}])
    );
}

#[test]
fn hotspot_prediction_ignores_unique_closed_unsaved_and_cancelled_paths() {
    let fx = fixture();
    let (id, worktree) = hotspot_change(&fx.path, &["one", "cancelled"]);
    fs::remove_file(worktree.join("cancelled")).unwrap();
    git(&worktree, &["add", "-A"]);
    git(
        &worktree,
        &["commit", "-qm", &format!("Cancel\n\nStw-Id: {id}")],
    );
    change(&worktree, &["save", &id], 0);
    fs::write(worktree.join("unsaved"), "not saved").unwrap();
    hotspot_change(&fx.path, &["two", "cancelled", "unsaved"]);
    let (closed, _) = hotspot_change(&fx.path, &["one", "two"]);
    change(&fx.path, &["abandon", &closed], 0);
    assert_eq!(predicted(&fx.path), json!([]));
    assert!(!hotspot_status(&fx.path, false).contains("Prediction:"));
}

#[test]
fn hotspot_prediction_excludes_inherited_paths_and_caps_the_status_view() {
    let fx = fixture();
    let (_, parent) = hotspot_change(&fx.path, &["shared", "src/a", "src/b", "src/c"]);
    hotspot_change(&parent, &["child-only"]);
    hotspot_change(&fx.path, &["shared", "src/a", "src/b", "src/c"]);
    let rows = predicted(&fx.path);
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert!(rows.as_array().unwrap().iter().all(|row| row["count"] == 2));
    // The full PATH status call has the same three-line limit across repositories.
    let second = fixture();
    hotspot_change(&second.path, &["other-1", "other-2"]);
    hotspot_change(&second.path, &["other-1", "other-2"]);
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "status",
            "--offline",
            fx.path.to_str().unwrap(),
            second.path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("(partial)"),
        "complete prediction: {output:?}"
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| line.contains("Prediction:"))
            .count(),
        3
    );
}

#[test]
fn a_partial_hotspot_projection_marks_predictions() {
    let fx = fixture();
    let (other, _) = hotspot_change(&fx.path, &["shared.txt"]);
    hotspot_change(&fx.path, &["shared.txt"]);
    assert_eq!(
        predicted(&fx.path),
        json!([{"path":"shared.txt","count":2,"kind":"predicted","partial":false}])
    );
    let (legacy, legacy_worktree) = start(&fx.path);
    gcommit(
        &fx.path,
        "other.txt",
        "Unverified range\n",
        &format!("Unverified range\n\nStw-Id: {other}"),
    );
    git(&legacy_worktree, &["checkout", "-q", "--detach", "main"]);
    change(&legacy_worktree, &["save", &legacy], 0);
    let status: Value = serde_json::from_str(&hotspot_status(&fx.path, true)).unwrap();
    let repo = &status["data"]["repos"][0];
    let incomplete = repo["changes"]["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == legacy)
        .unwrap();
    assert_eq!(incomplete["size"]["state"], "unknown", "{repo}");
    assert_eq!(
        repo["hotspots"],
        json!([{"path":"shared.txt","count":2,"kind":"predicted","partial":true}])
    );
    let text = hotspot_status(&fx.path, false);
    assert!(
        text.contains("Prediction: shared.txt · 2 open Changes (partial)"),
        "{text}"
    );
}

mod follow_up_author {
    use super::super::change::retarget;
    use super::*;

    fn finding(repo: &Path, severity: &str) -> (String, String) {
        let (id, _, head) = saved(repo);
        review(repo, "terra-1", &["start", &id], 0);
        review(
            repo,
            "sol-1",
            &[
                "comment",
                "--head",
                &head,
                "--file",
                "notes.txt",
                "--line",
                "1",
                "--severity",
                severity,
                "--text",
                "Fix in a follow-up",
            ],
            0,
        );
        (id, head)
    }

    fn claim(repo: &Path, id: &str, agent: &str) {
        let output = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(repo)
            .args(["claim", id, "--as", agent, "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn follow_up(repo: &Path, author: &str, base: Option<&str>) -> (String, String) {
        let mut args = vec!["start", "--name", "follow-up"];
        if let Some(base) = base {
            args.extend(["--base", base]);
        }
        let doc = change(repo, &args, 0);
        let id = doc["change"]["id"].as_str().unwrap().to_owned();
        let worktree = std::path::PathBuf::from(doc["change"]["worktree"].as_str().unwrap());
        let head = commit(&worktree, "follow-up.txt", "evidence\n", "Follow-up");
        change(&worktree, &["save", &id], 0);
        claim(repo, &id, author);
        (id, head)
    }

    #[test]
    fn follow_up_author_resolves_a_nit_and_status_names_who_closed_it() {
        let fx = fixture();
        let (a, from) = finding(&fx.path, "nit");
        let (b, head) = follow_up(&fx.path, "terra-2", None);
        let entry = cross_resolution(&fx.path, "terra-2", &from, &b, &head, 0);
        assert_eq!(
            entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["change"],
            b
        );
        assert_eq!(
            entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["by"],
            "terra-2"
        );
        let status = review(&fx.path, "terra-1", &["status", &a], 0);
        let ps = &status["data"]["items"][0]["patch_sets"][0];
        assert_eq!(ps["findings"].as_array().unwrap().len(), 1);
        assert_eq!(ps["findings"][0]["state"], "resolved");
        assert_eq!(ps["findings"][0]["resolution"]["by"], "terra-2");
        assert_eq!(ps["findings"][0]["resolution"]["change"], b);
    }

    #[test]
    fn other_agent_without_follow_up_change_is_refused() {
        let fx = fixture();
        let (a, from) = finding(&fx.path, "nit");
        let (b, head) = follow_up(&fx.path, "terra-2", None);
        let before = git(
            &fx.path,
            &["rev-parse", &format!("refs/stw/review/{a}/meta")],
        );
        let denied = cross_resolution(&fx.path, "outsider", &from, &b, &head, 2);
        assert_eq!(denied["error"]["code"], "not-follow-up-author");
        assert_eq!(
            git(
                &fx.path,
                &["rev-parse", &format!("refs/stw/review/{a}/meta")]
            ),
            before
        );
    }

    #[test]
    fn reviewer_of_the_finding_cannot_close_it_as_follow_up_author() {
        let fx = fixture();
        let (_, from) = finding(&fx.path, "nit");
        let (b, head) = follow_up(&fx.path, "sol-1", None);
        let denied = cross_resolution(&fx.path, "sol-1", &from, &b, &head, 2);
        assert_eq!(denied["error"]["code"], "not-follow-up-author");
    }

    #[test]
    fn saved_but_unrecorded_head_is_not_a_version() {
        let fx = fixture();
        let (_, from) = finding(&fx.path, "nit");
        let (b, _) = follow_up(&fx.path, "terra-2", None);
        let unrecorded = git(&fx.path, &["rev-parse", "HEAD"]);
        assert_eq!(
            cross_resolution(&fx.path, "terra-2", &from, &b, &unrecorded, 2)["error"]["code"],
            "not-a-version"
        );
    }

    fn clear(repo: &Path, id: &str, head: &str, reviewer: &str) {
        review(repo, "coordinator", &["start", id], 0);
        let reason = repo.join(format!("reason-{id}-{reviewer}.txt"));
        fs::write(&reason, "Reviewed the follow-up.").unwrap();
        review(
            repo,
            reviewer,
            &[
                "post",
                "--head",
                head,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason.to_str().unwrap(),
            ],
            0,
        );
    }

    #[test]
    fn follow_up_author_can_resolve_after_the_original_change_landed() {
        let fx = fixture();
        let (a, from) = finding(&fx.path, "blocking");
        let (b, head) = follow_up(&fx.path, "terra-2", None);
        clear(&fx.path, &b, &head, "sol-2");
        let base = git(&fx.path, &["rev-parse", "HEAD"]);
        git(&fx.path, &["branch", "-f", "landing", &base]);
        retarget(&fx.path, &a, "landing");
        change(
            &fx.path,
            &[
                "land",
                &a,
                "--into",
                "refs/heads/landing",
                "--expect-head",
                &from,
            ],
            0,
        );
        let entry = cross_resolution(&fx.path, "terra-2", &from, &b, &head, 0);
        assert_eq!(
            entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["change"],
            b
        );
        assert_eq!(
            entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["by"],
            "terra-2"
        );
    }

    #[test]
    fn blocking_finding_needs_a_trusted_clear_on_the_follow_up_patch_set() {
        for landed in [false, true] {
            let fx = fixture();
            let (a, from) = finding(&fx.path, "blocking");
            let (b, head) = follow_up(&fx.path, "terra-2", Some(&from));
            if landed {
                let base = git(&fx.path, &["rev-parse", "HEAD"]);
                git(&fx.path, &["branch", "-f", "landing", &base]);
                retarget(&fx.path, &a, "landing");
                change(
                    &fx.path,
                    &[
                        "land",
                        &a,
                        "--into",
                        "refs/heads/landing",
                        "--expect-head",
                        &from,
                    ],
                    0,
                );
            }
            let reference = format!("refs/stw/review/{a}/meta");
            let before = git(&fx.path, &["rev-parse", &reference]);
            let denied = cross_resolution(&fx.path, "terra-2", &from, &b, &head, 2);
            assert_eq!(denied["error"]["code"], "follow-up-not-cleared");
            review(&fx.path, "coordinator", &["start", &b], 0);
            let pending = cross_resolution(&fx.path, "terra-2", &from, &b, &head, 2);
            assert_eq!(pending["error"]["code"], "follow-up-not-cleared");
            assert_eq!(
                pending["error"]["message"],
                "the follow-up patch set cannot close this blocking finding: No trusted CLEAR has been recorded."
            );
            assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
            let own = fx.path.join("own.txt");
            fs::write(&own, "Own vote.").unwrap();
            review(
                &fx.path,
                "terra-2",
                &[
                    "post",
                    "--head",
                    &head,
                    "--vote",
                    "Code-Review=+2",
                    "--body-file",
                    own.to_str().unwrap(),
                ],
                0,
            );
            let own = cross_resolution(&fx.path, "terra-2", &from, &b, &head, 2);
            assert_eq!(own["error"]["code"], "follow-up-not-cleared");
            assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
            let reason = fx.path.join("reason.txt");
            fs::write(&reason, "Reviewed the follow-up.").unwrap();
            review(
                &fx.path,
                "sol-2",
                &[
                    "post",
                    "--head",
                    &head,
                    "--vote",
                    "Code-Review=+2",
                    "--body-file",
                    reason.to_str().unwrap(),
                ],
                0,
            );
            let entry = cross_resolution(&fx.path, "terra-2", &from, &b, &head, 0);
            assert_eq!(
                entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["change"],
                b
            );
        }
    }

    #[test]
    fn an_abandoned_follow_up_request_keeps_a_blocking_finding_open() {
        let fx = fixture();
        let (a, from) = finding(&fx.path, "blocking");
        let (b, head) = follow_up(&fx.path, "terra-2", Some(&from));
        clear(&fx.path, &b, &head, "sol-2");
        review(&fx.path, "terra-2", &["abandon", &b], 0);
        let reference = format!("refs/stw/review/{a}/meta");
        let before = git(&fx.path, &["rev-parse", &reference]);
        let denied = cross_resolution(&fx.path, "terra-2", &from, &b, &head, 2);
        assert_eq!(denied["error"]["code"], "follow-up-not-cleared");
        assert_eq!(
            denied["error"]["message"],
            "the follow-up patch set cannot close this blocking finding: No active review request."
        );
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
    }

    #[test]
    fn blocking_finding_of_an_open_change_needs_a_follow_up_built_on_it() {
        let fx = fixture();
        let (a, from) = finding(&fx.path, "blocking");
        let (unrelated, unrelated_head) = follow_up(&fx.path, "terra-2", None);
        clear(&fx.path, &unrelated, &unrelated_head, "sol-2");
        let reference = format!("refs/stw/review/{a}/meta");
        let before = git(&fx.path, &["rev-parse", &reference]);
        assert_eq!(
            cross_resolution(&fx.path, "terra-2", &from, &unrelated, &unrelated_head, 2)["error"]
                ["code"],
            "not-a-successor"
        );
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
        let (built, built_head) = follow_up(&fx.path, "terra-3", Some(&from));
        clear(&fx.path, &built, &built_head, "sol-2");
        let entry = cross_resolution(&fx.path, "terra-3", &from, &built, &built_head, 0);
        assert_eq!(
            entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["change"],
            built
        );
        assert_eq!(
            entry["data"]["items"][0]["changes"][0]["finding"]["resolution"]["by"],
            "terra-3"
        );
    }
}

#[test]
fn a_reviewer_withdraws_an_own_finding_and_nobody_else_can() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let finding = |agent: &str| {
        review(
            &fx.path,
            agent,
            &[
                "comment",
                "--head",
                &head,
                "--file",
                "notes.txt",
                "--line",
                "1",
                "--severity",
                "blocking",
                "--text",
                "Wrong",
            ],
            0,
        )
    };
    finding("sol-1");
    let reason = fx.path.join("withdraw-reason");
    fs::write(&reason, "Reviewed exact changes").unwrap();
    let clear = |agent: &str, exit: i32| {
        review(
            &fx.path,
            agent,
            &[
                "post",
                "--head",
                &head,
                "--vote",
                "Code-Review=+2",
                "--body-file",
                reason.to_str().unwrap(),
            ],
            exit,
        )
    };
    assert_eq!(clear("sol-2", 2)["code"], "clear-with-open-blocking");

    let withdraw = |agent: &str, extra: &[&str], exit: i32| {
        let mut args = vec!["resolve", "--head", head.as_str(), "c1", "--withdrawn"];
        args.extend(extra);
        review(&fx.path, agent, &args, exit)
    };
    // another reviewer, the owner and the human do not withdraw it; a note is required
    for agent in ["sol-2", "terra-1", "human"] {
        let doc = withdraw(agent, &["--note", "not mine"], 2);
        assert_eq!(doc["error"]["code"], "not-finding-author", "{agent}: {doc}");
    }
    let chain = git(
        &fx.path,
        &["rev-list", "--count", &format!("refs/stw/review/{id}/meta")],
    );
    withdraw("sol-1", &["--note", " "], 2);
    assert_eq!(
        git(
            &fx.path,
            &["rev-list", "--count", &format!("refs/stw/review/{id}/meta")]
        ),
        chain
    );

    let doc = withdraw("sol-1", &["--note", "Misread the diff"], 0);
    assert_eq!(doc["notices"], json!([]), "{doc}");
    let chain = git(
        &fx.path,
        &["log", "--format=%B", &format!("refs/stw/review/{id}/meta")],
    );
    assert!(chain.contains("Stw-State: withdrawn"), "{chain}");
    clear("sol-2", 0);
    // a withdrawn finding is closed: it cannot be withdrawn twice
    assert_eq!(
        withdraw("sol-1", &["--note", "again"], 2)["error"]["code"],
        "not-open"
    );
    let reference = format!("refs/stw/review/{id}/meta");
    let before = git(&fx.path, &["rev-parse", &reference]);
    let denied = review(
        &fx.path,
        "sol-1",
        &["resolve", "--head", &head, "c1", "--reopen"],
        2,
    );
    assert_eq!(denied["error"]["code"], "not-author");
    assert_eq!(
        denied["error"]["message"],
        "only someone other than the finding author can reopen it"
    );
    assert_eq!(git(&fx.path, &["rev-parse", &reference]), before);
    // the owner still reopens it
    review(
        &fx.path,
        "terra-1",
        &["resolve", "--head", &head, "c1", "--reopen"],
        0,
    );
    assert_eq!(clear("sol-3", 2)["code"], "clear-with-open-blocking");
}

#[test]
fn a_minus_one_with_every_blocking_finding_resolved_asks_for_a_new_vote() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    review(
        &fx.path,
        "sol-1",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Wrong",
        ],
        0,
    );
    review(
        &fx.path,
        "sol-1",
        &[
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "1",
            "--severity",
            "blocking",
            "--text",
            "Also wrong",
        ],
        0,
    );
    review(
        &fx.path,
        "sol-1",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    let next = |fx: &crate::common::Fx| {
        let status = review(&fx.path, "terra-1", &["status", &id], 0);
        let row = &status["data"]["items"][0];
        (
            row["workflow"]["next_action"].clone(),
            row["patch_sets"][0]["verdict"].clone(),
        )
    };
    // an open blocking finding: fix it
    assert_eq!(next(&fx), ("fix-findings".into(), "findings".into()));
    let blocked = review(&fx.path, "terra-1", &["check", &id], 2);
    assert!(
        blocked["message"]
            .as_str()
            .unwrap()
            .contains("Open blocking findings."),
        "{blocked}"
    );

    // one of two findings is withdrawn: the other one still blocks
    review(
        &fx.path,
        "sol-1",
        &[
            "resolve",
            "--head",
            &head,
            "c2",
            "--withdrawn",
            "--note",
            "Misread the diff",
        ],
        0,
    );
    assert_eq!(next(&fx), ("fix-findings".into(), "findings".into()));
    // the last one is withdrawn: the -1 stays, the next step is a new vote of the reviewer
    review(
        &fx.path,
        "sol-1",
        &[
            "resolve",
            "--head",
            &head,
            "c1",
            "--withdrawn",
            "--note",
            "Misread the diff",
        ],
        0,
    );
    assert_eq!(next(&fx), ("re-vote".into(), "findings".into()));
    let checked = review(&fx.path, "terra-1", &["check", &id], 2);
    let message = checked["message"].as_str().unwrap();
    assert_eq!(checked["code"], "findings", "{checked}");
    assert!(
        message.contains("Re-vote needed: sol-1 votes again"),
        "{checked}"
    );
    assert!(!message.contains("Open blocking findings."), "{checked}");
    // the -1 keeps its effect until then (D-20261218-06)
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    assert_eq!(
        status["data"]["items"][0]["phase"], "changes-requested",
        "{status}"
    );

    // the new vote of the same reviewer ends it
    let reason = fx.path.join("revote-reason");
    fs::write(&reason, "Reviewed exact changes").unwrap();
    review(
        &fx.path,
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
        0,
    );
    assert_eq!(next(&fx), ("ready".into(), "clear".into()));
}

#[test]
fn a_new_vote_is_asked_per_reviewer_not_for_the_whole_patch_set() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    // sol-1 votes -1 without a finding; sol-2 votes -1 with two blocking findings
    review(
        &fx.path,
        "sol-1",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    for text in ["Wrong", "Also wrong"] {
        review(
            &fx.path,
            "sol-2",
            &[
                "comment",
                "--head",
                &head,
                "--file",
                "notes.txt",
                "--line",
                "1",
                "--severity",
                "blocking",
                "--text",
                text,
            ],
            0,
        );
    }
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    let withdraw = |finding: &str| {
        review(
            &fx.path,
            "sol-2",
            &[
                "resolve",
                "--head",
                &head,
                finding,
                "--withdrawn",
                "--note",
                "Misread the diff",
            ],
            0,
        )
    };
    let next = || {
        let status = review(&fx.path, "terra-1", &["status", &id], 0);
        status["data"]["items"][0]["workflow"]["next_action"].clone()
    };
    let check = || {
        review(&fx.path, "terra-1", &["check", &id], 2)["message"]
            .as_str()
            .unwrap()
            .to_owned()
    };

    // one finding of sol-2 is still open: nobody is asked to vote again
    withdraw("c1");
    assert_eq!(next(), "fix-findings");
    let message = check();
    assert!(
        message.contains("Code-Review=-1 from sol-2 requests changes."),
        "{message}"
    );
    assert!(!message.contains("Re-vote needed"), "{message}");

    // every finding of sol-2 is closed: sol-2 votes again, sol-1 has nothing to fix or to resolve, so the
    // patch set as a whole still asks for fixes
    withdraw("c2");
    assert_eq!(next(), "fix-findings");
    let message = check();
    assert!(
        message.contains("Re-vote needed: sol-2 votes again"),
        "{message}"
    );
    assert!(!message.contains("Re-vote needed: sol-1"), "{message}");
    assert!(
        message.contains("Code-Review=-1 from sol-1 requests changes."),
        "{message}"
    );
}

#[test]
fn an_open_blocking_finding_of_another_reviewer_keeps_fix_findings() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let comment = |agent: &str, text: &str| {
        review(
            &fx.path,
            agent,
            &[
                "comment",
                "--head",
                &head,
                "--file",
                "notes.txt",
                "--line",
                "1",
                "--severity",
                "blocking",
                "--text",
                text,
            ],
            0,
        )
    };
    comment("sol-2", "Wrong");
    review(
        &fx.path,
        "sol-2",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    review(
        &fx.path,
        "sol-2",
        &[
            "resolve",
            "--head",
            &head,
            "c1",
            "--withdrawn",
            "--note",
            "Misread the diff",
        ],
        0,
    );
    let status = |action: &str| {
        let status = review(&fx.path, "terra-1", &["status", &id], 0);
        assert_eq!(
            status["data"]["items"][0]["workflow"]["next_action"], action,
            "{status}"
        );
    };
    status("re-vote");
    // sol-3 has no vote but an open blocking finding
    comment("sol-3", "Third");
    status("fix-findings");
}

#[test]
fn changelog_proposed_then_published_once_without_review_notes() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    let text = "List Changes by topic.";
    review(
        &fx.path,
        "coordinator",
        &["start", &id, "--changelog", "earlier"],
        0,
    );
    let start = review(
        &fx.path,
        "coordinator",
        &["start", &id, "--changelog", text],
        0,
    );
    assert_eq!(start["request"]["changelog"], json!({"text":text}));
    review(&fx.path, "coordinator", &["start", &id], 0);
    assert_eq!(
        review(&fx.path, "sol", &["status", &id], 0)["data"]["items"][0]["changelog"],
        json!({"text":text})
    );
    let body = fx.path.join(".git/rationale");
    fs::write(&body, "private rationale").unwrap();
    review(
        &fx.path,
        "sol",
        &[
            "post",
            &id,
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            body.to_str().unwrap(),
        ],
        0,
    );
    assert_eq!(
        change(&fx.path, &["land", &id, "--dry-run"], 0)["data"]["items"][0]["changes"][0]
            ["changelog"],
        json!({"text":text})
    );
    let read = ["read", "changes", &id];
    assert_ne!(super::data_store::data(&fx.path, &read, "").0, 0);
    change(&fx.path, &["land", &id], 0);
    let (exit, doc) = super::data_store::data(&fx.path, &read, "");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["data"]["events"].as_array().unwrap().len(), 1);
    let event = &doc["data"]["events"][0];
    assert_eq!(event["changelog"], json!({"text":text}));
    assert_eq!(event["head"], head);
    assert_eq!(
        change(&fx.path, &["show", &id], 0)["data"]["change"]["changelog"],
        event["changelog"]
    );
    assert_eq!(event["commits"], json!([head]));
    assert_eq!(
        event["review"],
        json!({"reviewer":"sol","verdict":"clear","head":head})
    );
    assert!(!doc.to_string().contains("private rationale"));
    let remote = tempfile::tempdir().unwrap();
    git(remote.path(), &["init", "--bare", "-q"]);
    fx.set_origin_url(remote.path().to_str().unwrap());
    assert_eq!(
        super::data_store::data(&fx.path, &["push", "--data"], "").0,
        0
    );
    let second = fixture();
    second.set_origin_url(remote.path().to_str().unwrap());
    assert_eq!(super::data_store::data(&second.path, &["fetch"], "").0, 0);
    assert_eq!(
        super::data_store::data(&second.path, &read, "").1["data"]["events"],
        doc["data"]["events"]
    );
    assert_eq!(
        git(
            remote.path(),
            &["for-each-ref", "--format=%(refname)", "refs/stw/"]
        ),
        format!("refs/stw/data/changes/{id}")
    );
}

#[test]
fn changelog_land_overrides_proposal_in_either_direction() {
    for (proposal, replacement, expected) in [
        (
            vec!["--changelog", "private draft"],
            vec!["--changelog-skip"],
            json!({"skip":true}),
        ),
        (
            vec!["--changelog-skip"],
            vec!["--changelog", "Published."],
            json!({"text":"Published."}),
        ),
    ] {
        let fx = fixture();
        let (id, _, _) = saved(&fx.path);
        review(
            &fx.path,
            "coordinator",
            &[&["start", id.as_str()][..], &proposal].concat(),
            0,
        );
        change(
            &fx.path,
            &[&["land", id.as_str()][..], &replacement].concat(),
            0,
        );
        let (exit, doc) = super::data_store::data(&fx.path, &["read", "changes", &id], "");
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["data"]["events"][0]["changelog"], expected);
        assert!(!doc.to_string().contains("private draft"));
    }
}

#[test]
fn changelog_bad_entries_leave_the_review_and_target_untouched() {
    let fx = fixture();
    let (id, _, _) = saved(&fx.path);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    for flags in [
        vec!["--changelog", "  "],
        vec!["--changelog", "first\nsecond"],
        vec!["--changelog", "text", "--changelog-skip"],
    ] {
        for command in [["review", "start"], ["change", "land"]] {
            let out = Command::new(env!("CARGO_BIN_EXE_stw"))
                .current_dir(&fx.path)
                .args(command)
                .arg(&id)
                .args(&flags)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2), "{command:?} {flags:?} {out:?}");
        }
    }
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), base);
    assert!(git(
        &fx.path,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/stw/review/",
            "refs/stw/data/changes/"
        ]
    )
    .is_empty());
}

#[test]
fn changelog_preflight_refuses_an_invalid_public_chain_before_moving_main() {
    let fx = fixture();
    let (id, _, _) = saved(&fx.path);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let public = format!("refs/stw/data/changes/{id}");
    git(&fx.path, &["update-ref", &public, &base]);
    change(&fx.path, &["land", &id, "--changelog-skip"], 2);
    assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), base);
}

#[test]
fn changelog_dry_runs_show_a_refusal_of_the_public_record() {
    for damaged_history in [false, true] {
        let fx = fixture();
        let (id, _, head) = saved(&fx.path);
        review(
            &fx.path,
            "coordinator",
            &["start", &id, "--changelog", "Listed."],
            0,
        );
        if damaged_history {
            let reference = format!("refs/stw/review/{id}/meta");
            git(&fx.path, &["update-ref", &reference, "HEAD"]);
        } else {
            git(&fx.path, &["config", "author.name", "Someone Else"]);
        }
        let base = git(&fx.path, &["rev-parse", "HEAD"]);
        let land = change(&fx.path, &["land", &id, "--dry-run"], 2);
        assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), base);
        git(&fx.path, &["merge", "--ff-only", &head]);
        let planned = change(
            &fx.path,
            &["reconcile", &id, "--into", "main", "--dry-run"],
            0,
        );
        let row = &planned["data"]["items"][0]["changes"][0];
        assert_eq!(row["state"], "skipped", "{planned}");
        assert_eq!(row["code"], land["error"]["code"], "{planned} {land}");
    }
}

#[test]
fn changelog_finish_command_keeps_the_landing_decision() {
    for (flags, expected) in [
        (vec!["--changelog-skip"], "--changelog-skip"),
        (
            vec!["--changelog", "Author's note"],
            r#"--changelog='Author'\''s note'"#,
        ),
    ] {
        let fx = fixture();
        let (id, ws, _) = saved(&fx.path);
        review(
            &fx.path,
            "coordinator",
            &["start", &id, "--changelog", "private draft"],
            0,
        );
        let bin = tempfile::tempdir().unwrap();
        let path = super::change::fake_git_wrapping(bin.path(),"--ff-only","",
            &format!("echo late > '{ws}/late'; '{git}' -C '{ws}' add late; '{git}' -C '{ws}' commit -qm late -m 'Stw-Id: {id}' >&2",
                ws=ws.display(),git=super::change::real_git().display()));
        let args = [&["land", id.as_str()][..], &flags].concat();
        let doc = super::change::json_with_path(&fx.path, &args, &path, 1);
        assert_eq!(doc["error"]["code"], "close-failed", "{doc}");
        assert_eq!(
            doc["error"]["next"][0]["command"],
            format!("stw change land {id} --into main {expected}")
        );
    }
}

#[test]
fn changelog_explicit_skip_works_with_broken_history() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "coordinator", &["start", &id], 0);
    let reason = fx.path.join(".git/rationale");
    fs::write(&reason, "Reviewed the patch set.").unwrap();
    review(
        &fx.path,
        "sol",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let reference = format!("refs/stw/review/{id}/meta");
    let tip = git(&fx.path, &["rev-parse", &reference]);
    git(&fx.path, &["update-ref", &reference, "HEAD"]);
    change(&fx.path, &["land", &id, "--changelog-skip"], 0);
    let (_, doc) = super::data_store::data(&fx.path, &["read", "changes", &id], "");
    assert_eq!(doc["data"]["events"][0]["changelog"], json!({"skip":true}));
    git(&fx.path, &["update-ref", &reference, &tip]);
    let shown = change(&fx.path, &["show", &id], 0);
    let landing = &shown["data"]["change"]["landing"];
    assert_eq!(landing["checks"]["value"], json!([]), "{shown}");
    assert_eq!(landing["review"]["reason"], "not-recorded", "{shown}");
}

#[test]
fn changelog_real_result_alone_is_public() {
    for (vote, published) in [("Code-Review=+1", false), ("Code-Review=+2", true)] {
        let fx = fixture();
        let (id, _, head) = saved(&fx.path);
        review(&fx.path, "coordinator", &["start", &id], 0);
        let body = fx.path.join(".git/rationale");
        fs::write(&body, "Independent inspection of this patch set.").unwrap();
        review(
            &fx.path,
            "sol",
            &[
                "post",
                &id,
                "--head",
                &head,
                "--vote",
                vote,
                "--body-file",
                body.to_str().unwrap(),
            ],
            0,
        );
        change(&fx.path, &["land", &id], 0);
        let (code, doc) = super::data_store::data(&fx.path, &["read", "changes", &id], "");
        assert_eq!(code == 0, published, "{doc}");
        if published {
            assert_eq!(doc["data"]["events"][0]["review"]["verdict"], "clear");
        }
    }
}

#[test]
fn changelog_reconcile_takes_the_latest_proposal() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    for text in ["first", "last"] {
        review(
            &fx.path,
            "coordinator",
            &["start", &id, "--changelog", text],
            0,
        );
    }
    git(&fx.path, &["merge", "--ff-only", &head]);
    change(&fx.path, &["reconcile", &id, "--into", "main"], 0);
    let (_, doc) = super::data_store::data(&fx.path, &["read", "changes", &id], "");
    assert_eq!(
        doc["data"]["events"][0]["changelog"],
        json!({"text":"last"}),
        "{doc}"
    );
}

#[test]
fn changelog_no_proposal_and_no_verdict_keeps_the_change_local() {
    let fx = fixture();
    let (id, _, _) = saved(&fx.path);
    change(&fx.path, &["land", &id], 0);
    let (exit, doc) = super::data_store::data(&fx.path, &["read", "changes", &id], "");
    assert_eq!(doc["error"]["code"], "not-found", "{exit} {doc}");
}

#[test]
fn change_inspect_since_review_uses_vote_and_excludes_upstream() {
    let fx = fixture();
    let (id, ws, head) = saved(&fx.path);
    review(
        &fx.path,
        "coordinator",
        &["start", &id, "--model", "Terra/1", "--reviewer", "sol-1"],
        0,
    );
    change(&ws, &["diff", "--since-review"], 2);
    review(
        &fx.path,
        "sol-1",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    assert_eq!(change(&ws, &["diff", "--since-review"], 0)["diff"], "");
    commit(&ws, "extra", "added\n", "fix: additional");
    change(&ws, &["save"], 0);
    let delta = change(&fx.path, &["diff", &id, "--since-review"], 0);
    assert_eq!(delta["from"], head);
    let patch = delta["diff"].as_str().unwrap();
    assert!(
        patch.contains("+added") && !patch.contains("+first"),
        "{delta}"
    );
    commit(&fx.path, "upstream", "unrelated\n", "other");
    change(&ws, &["rebase", &id], 0);
    let error = change(&ws, &["diff", "--since-review"], 2);
    assert_eq!(error["error"]["code"], "review-base-changed", "{error}");
}

fn review_messages(repo: &Path) -> Vec<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(repo)
        .args(["message", "list", "--all", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"]["items"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn a_vote_wakes_the_recorded_owner_and_a_comment_keeps_its_text_in_the_review() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    let request = review(
        &fx.path,
        "writer",
        &["start", &id, "--reviewer", "reader"],
        0,
    );
    assert_eq!(request["request"]["author"], "writer");
    let child = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args([
            "message",
            "wait",
            "--as",
            "writer",
            "--from",
            "reader",
            "--timeout",
            "12s",
            "--json",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    let vote = review(
        &fx.path,
        "reader",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let waited: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(waited["data"]["items"].as_array().unwrap().len(), 1);
    let sent = &waited["data"]["items"][0];
    assert_eq!(sent["change"], id);
    assert_eq!(sent["from"], "reader");
    assert_eq!(sent["to"], "writer");
    let text = sent["text"].as_str().unwrap();
    assert!(
        text.contains("Code-Review=-1") && text.contains("PS 1"),
        "{text}"
    );
    assert!(text.contains(&format!("stw review status {id}")), "{text}");
    assert_eq!(vote["v"], 2);
    let comment = |who: &str| {
        review(
            &fx.path,
            who,
            &[
                "comment",
                "--head",
                &head,
                "--file",
                "notes.txt",
                "--line",
                "2",
                "--severity",
                "nit",
                "--text",
                "kept in the review only",
            ],
            0,
        )
    };
    let finding = comment("reader");
    assert_eq!(finding["schema_version"], 5);
    assert_eq!(
        finding["data"]["items"][0]["changes"][0]["finding"]["id"],
        format!("{id}/1#c1")
    );
    comment("writer");
    let messages = review_messages(&fx.path);
    assert_eq!(messages.len(), 2, "{messages:?}");
    let note = messages.iter().find(|m| m["id"] != sent["id"]).unwrap();
    assert_eq!(note["to"], "writer");
    assert_eq!(note["from"], "reader");
    assert_eq!(note["change"], id);
    let text = note["text"].as_str().unwrap();
    assert!(
        text.contains("nit") && text.contains("c1") && text.contains("PS 1"),
        "{text}"
    );
    assert!(text.contains(&format!("stw review status {id}")), "{text}");
    assert!(!text.contains("kept in the review only"), "{text}");
}

#[test]
fn a_review_addressed_to_an_owner_named_all_never_broadcasts() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "all", &["start", &id], 0);
    let vote = review(
        &fx.path,
        "reader",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    let warning = vote["warnings"][0].as_str().unwrap();
    assert!(
        warning.contains("message") && warning.contains("all"),
        "{vote}"
    );
    assert!(review_messages(&fx.path).is_empty());
    let status = review(&fx.path, "all", &["status", &id], 0);
    assert_eq!(status["data"]["items"][0]["review"]["code_review"], -1);
}

#[test]
fn a_failed_notification_keeps_the_vote_and_reports_a_warning() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "writer", &["start", &id], 0);
    fs::create_dir_all(fx.path.join(".git/refs/stw/data")).unwrap();
    fs::write(fx.path.join(".git/refs/stw/data/messages"), "blocked").unwrap();
    let vote = review(
        &fx.path,
        "reader",
        &["post", "--head", &head, "--vote", "Code-Review=-1"],
        0,
    );
    let warning = vote["warnings"][0].as_str().unwrap();
    assert!(
        warning.contains("message") && warning.contains("writer"),
        "{vote}"
    );
    let status = review(&fx.path, "writer", &["status", &id], 0);
    assert_eq!(
        status["data"]["items"][0]["review"]["code_review"], -1,
        "{status}"
    );
}

#[test]
fn finding_model_comes_only_from_the_comment_itself() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(
        &fx.path,
        "coord",
        &["start", &id, "--model", "Coordinator"],
        0,
    );
    for model in [Some("Source model"), None] {
        let mut args = vec![
            "comment",
            "--head",
            &head,
            "--file",
            "notes.txt",
            "--line",
            "2",
            "--severity",
            "info",
            "--text",
            "Check this",
        ];
        if let Some(model) = model {
            args.extend(["--model", model]);
        }
        review(&fx.path, "rev-a", &args, 0);
    }
    let status = review(&fx.path, "rev-a", &["status", &id], 0);
    let comments = &status["data"]["items"][0]["patch_sets"][0]["findings"];
    assert_eq!(comments[0]["model"], "Source model", "{comments}");
    assert_eq!(comments[1].get("model"), Some(&Value::Null), "{comments}");
}

#[test]
fn an_older_carry_offer_uses_its_own_predecessor() {
    let fx = fixture();
    let (id, ws, first) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let base = git(&fx.path, &["rev-parse", "main"]);
    let target = commit(&fx.path, "unrelated", "new\n", "feat: unrelated");
    git(&ws, &["rebase", "-q", "--onto", &target, &base]);
    change(&ws, &["save", &id, "--base", &target], 0);
    commit(&ws, "third", "third\n", "feat: third");
    change(&ws, &["save", &id], 0);
    let why = fx.path.join("why.txt");
    fs::write(&why, "Inspected the complete range.").unwrap();
    review(
        &fx.path,
        "sol-1",
        &[
            "post",
            "--historical",
            "--head",
            &first,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            why.to_str().unwrap(),
        ],
        0,
    );
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    let sets = &status["data"]["items"][0]["patch_sets"];
    assert_eq!(sets[1]["carry"]["from"], format!("{id}/1"), "{status}");
    assert_eq!(sets[1]["carry"]["possible"], true, "{status}");
    assert!(sets[2]["carry"].is_null(), "{status}");
}

#[test]
fn review_status_schema_preserves_refusal_next() {
    let fx = fixture();
    let refused = review(&fx.path, "reviewer", &["status", "NOPE"], 2);
    assert_eq!(
        refused["error"]["next"][0]["command"], "stw review --help",
        "{refused}"
    );
}

#[test]
fn a_changed_patch_set_reports_that_carry_is_not_possible() {
    let fx = fixture();
    let (id, ws, first) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let why = fx.path.join("why.txt");
    fs::write(&why, "Inspected the complete range.").unwrap();
    review(
        &fx.path,
        "sol-1",
        &[
            "post",
            "--head",
            &first,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            why.to_str().unwrap(),
        ],
        0,
    );
    commit(&ws, "new", "changed\n", "feat: change content");
    change(&ws, &["save", &id], 0);
    let status = review(&fx.path, "terra-1", &["status", &id], 0);
    let carry = &status["data"]["items"][0]["patch_sets"][1]["carry"];
    assert_eq!(carry["possible"], false, "{status}");
    assert!(
        carry["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "{status}"
    );
}

#[test]
fn landing_records_the_direct_review_and_checks() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&fx.path, &["branch", "staging", &base]);
    retarget(&fx.path, &id, "staging");
    review(&fx.path, "terra", &["start", &id, "--base", &base], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact changes.").unwrap();
    review(
        &fx.path,
        "sol",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    change(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            "refs/heads/staging",
            "--expect-head",
            &head,
            "--expect-target",
            &base,
            "--check",
            "true",
        ],
        0,
    );
    let shown = change(&fx.path, &["show", &id], 0);
    let landing = &shown["data"]["change"]["landing"];
    assert_eq!(landing["review"]["value"]["reviewer"], "sol", "{shown}");
    assert_eq!(landing["review"]["value"]["chain"], json!([1]), "{shown}");
    assert_eq!(landing["checks"]["value"][0]["command"], "true", "{shown}");
    let output = super::change::stw(&fx.path, &["show", &id]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("sol (patch set 1)"), "{text}");
    assert!(text.contains("true"), "{text}");
}

#[test]
fn landing_retry_after_reviewed_move() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    git(&fx.path, &["branch", "staging", &base]);
    retarget(&fx.path, &id, "staging");
    review(&fx.path, "terra", &["start", &id, "--base", &base], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact changes.").unwrap();
    review(
        &fx.path,
        "sol",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let lock = fx
        .path
        .join(format!(".git/refs/stw/recovery/{id}/head.lock"));
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    fs::write(&lock, "busy").unwrap();
    let failure = change(
        &fx.path,
        &[
            "land",
            &id,
            "--reviewed",
            "--into",
            "refs/heads/staging",
            "--expect-head",
            &head,
            "--expect-target",
            &base,
            "--check",
            "true",
        ],
        1,
    );
    assert_eq!(failure["error"]["code"], "close-failed", "{failure}");
    assert_eq!(git(&fx.path, &["rev-parse", "staging"]), head);
    fs::remove_file(lock).unwrap();
    change(&fx.path, &["land", &id, "--into", "refs/heads/staging"], 0);
    let shown = change(&fx.path, &["show", &id], 0);
    let landing = &shown["data"]["change"]["landing"];
    for field in ["review", "checks"] {
        assert_eq!(landing[field]["reason"], "not-recorded", "{shown}");
    }
}

#[test]
fn landing_plain_direct() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra", &["start", &id], 0);
    let reason = fx.path.join("rationale.txt");
    fs::write(&reason, "Reviewed exact changes.").unwrap();
    review(
        &fx.path,
        "sol",
        &[
            "post",
            "--head",
            &head,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    change(&fx.path, &["land", &id], 0);
    let shown = change(&fx.path, &["show", &id], 0);
    let landing = &shown["data"]["change"]["landing"];
    assert_eq!(landing["review"]["value"]["reviewer"], "sol", "{shown}");
}

#[test]
fn landing_after_manual_merge() {
    let fx = fixture();
    let (id, _, head) = saved(&fx.path);
    git(&fx.path, &["merge", "--ff-only", &head]);
    change(&fx.path, &["land", &id], 0);
    let shown = change(&fx.path, &["show", &id], 0);
    let landing = &shown["data"]["change"]["landing"];
    for field in ["review", "checks"] {
        assert_eq!(landing[field]["reason"], "not-recorded", "{shown}");
    }
}

#[test]
fn landing_records_carried_review_back_to_the_original_vote() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (id, worktree, old) = saved(&fx.path);

    review(&fx.path, "terra", &["start", &id], 0);
    let reason = fx.path.join("reason");
    fs::write(&reason, "Reviewed exact changes.").unwrap();
    review(
        &fx.path,
        "sol",
        &[
            "post",
            "--head",
            &old,
            "--vote",
            "Code-Review=+2",
            "--body-file",
            reason.to_str().unwrap(),
        ],
        0,
    );
    let newer = commit(&fx.path, "upstream", "unrelated\n", "Upstream");
    git(&worktree, &["rebase", "--onto", &newer, &base]);
    change(&worktree, &["save", &id], 0);
    let head = git(&worktree, &["rev-parse", "HEAD"]);
    review(
        &fx.path,
        "peer",
        &["carry", "--from", &old, "--to", &head],
        0,
    );
    change(&fx.path, &["land", &id], 0);
    let shown = change(&fx.path, &["show", &id], 0);
    let vote = &shown["data"]["change"]["landing"]["review"]["value"];
    assert_eq!(vote["reviewer"], "sol", "{shown}");
    assert_eq!(vote["chain"], json!([1, 2]), "{shown}");
}

#[test]
fn landing_without_review_and_legacy_landing_have_distinct_evidence() {
    let fx = fixture();
    let (id, _, _) = saved(&fx.path);
    retarget(&fx.path, &id, "staging");
    change(&fx.path, &["land", &id, "--into", "refs/heads/staging"], 0);
    let shown = change(&fx.path, &["show", &id], 0);
    let landing = &shown["data"]["change"]["landing"];
    assert_eq!(
        landing["review"],
        json!({"state":"ok","value":null}),
        "{shown}"
    );
    assert_eq!(landing["checks"]["value"], json!([]), "{shown}");

    let reference = format!("refs/stw/recovery/{id}/meta");
    let mut meta: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &reference])).unwrap();
    let closed = meta["facts"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|f| f["k"] == "closed")
        .unwrap()
        .as_object_mut()
        .unwrap();
    closed.remove("review_evidence");
    closed.remove("checks");
    let file = fx.path.join("legacy-meta");
    fs::write(&file, serde_json::to_vec(&meta).unwrap()).unwrap();
    let oid = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &reference, &oid]);
    let shown = change(&fx.path, &["show", &id], 0);
    let landing = &shown["data"]["change"]["landing"];
    assert_eq!(landing["review"]["reason"], "not-recorded", "{shown}");
    assert_eq!(landing["checks"]["reason"], "not-recorded", "{shown}");
    let output = super::change::stw(&fx.path, &["show", &id]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert_eq!(text.matches("not recorded").count(), 2, "{text}");
}

#[test]
fn empty_change_is_not_a_parent_of_an_unrelated_change() {
    let fx = fixture();
    let (empty, empty_worktree) = start(&fx.path);
    let saved_empty = change(&empty_worktree, &["save", &empty], 0);
    assert!(saved_empty["data"]["items"][0]["changes"][0]["patch_set"].is_null());
    let shown = change(&fx.path, &["show", &empty], 0);
    assert_eq!(shown["data"]["change"]["patch_sets"], json!([]));
    let (id, _, head) = saved(&fx.path);
    assert_ne!(empty, id);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reason = fx.path.join("review-reason");
    fs::write(&reason, "Reviewed exact patch").unwrap();
    review(
        &fx.path,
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
        0,
    );
    let result = review(&fx.path, "terra-1", &["check", &id], 0);
    assert_eq!(result["head"], head);
}

#[test]
fn a_saved_empty_rewrite_is_not_a_parent_of_an_unrelated_change() {
    let fx = fixture();
    let base = git(&fx.path, &["rev-parse", "HEAD"]);
    let (empty, worktree, old_head) = saved(&fx.path);
    let meta_ref = format!("refs/stw/changes/{empty}/meta");
    let mut metadata: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta_ref])).unwrap();
    let facts = metadata["facts"].as_array_mut().unwrap();
    facts.push(json!({"k":"edge", "old":old_head, "new":base, "kind":"rebase", "number":2}));
    facts.push(json!({"k":"base", "v":base}));
    metadata["current"] = json!(2);
    let file = fx.path.join("legacy-rewrite.json");
    fs::write(&file, serde_json::to_vec(&metadata).unwrap()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &meta_ref, &blob]);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/changes/{empty}/head"),
            &base,
        ],
    );
    let local_file = fx.path.join(format!(".git/stw/changes/{empty}.json"));
    let mut local: Value = serde_json::from_slice(&fs::read(&local_file).unwrap()).unwrap();
    local["saved_head"] = json!(base);
    fs::write(&local_file, serde_json::to_vec(&local).unwrap()).unwrap();
    git(&worktree, &["checkout", "--detach", &base]);
    let shown = change(&fx.path, &["show", &empty], 0);
    assert!(
        shown["data"]["change"]["patch_sets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|ps| ps["head"] == base && ps["base"]["value"] == base),
        "{shown}"
    );
    let (id, _, head) = saved(&fx.path);
    review(&fx.path, "terra-1", &["start", &id], 0);
    let reason = fx.path.join("other-review-reason");
    fs::write(&reason, "Reviewed exact patch").unwrap();
    review(
        &fx.path,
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
        0,
    );
    let result = review(&fx.path, "terra-1", &["check", &id], 0);
    assert_eq!(result["head"], head);

    let removed = metadata["facts"].as_array_mut().unwrap().pop().unwrap();
    assert_eq!(removed["k"], "base");
    fs::write(&file, serde_json::to_vec(&metadata).unwrap()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &meta_ref, &blob]);
    let unknown = review(&fx.path, "terra-1", &["check", &id], 3);
    assert_eq!(unknown["code"], "incomplete");
    assert!(
        unknown["message"]
            .as_str()
            .unwrap()
            .contains("base is unknown"),
        "{unknown}"
    );
}
