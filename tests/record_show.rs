use std::process::Command;

#[test]
fn show_reads_the_requested_git_commit_without_a_task() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    let commit = |message: &str| {
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "--allow-empty",
            "-qm",
            message,
        ]);
        git(&["rev-parse", "HEAD"])
    };
    let oid = commit("first\n\nbody");
    let second = commit("second");
    let show = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(dir.path())
            .args(["record", "show"])
            .args(args)
            .output()
            .unwrap()
    };
    let out = show(&[&oid, "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["schema_version"], 5);
    assert_eq!(doc["outcome"], "shown");
    assert_eq!(doc["writes"], serde_json::json!([]));
    let doc = &doc["data"];
    assert_eq!(doc["oid"], oid);
    assert_eq!(doc["message"], "first\n\nbody\n");
    assert_eq!(doc["parents"], serde_json::json!([]));
    assert_eq!(doc["author"], "Test <test@example.org>");
    assert_eq!(doc["message_exact"], true);
    assert_eq!(doc["text_exact"], true);
    assert_eq!(doc["tree"], git(&["rev-parse", "HEAD^{tree}"]));
    let child = show(&[&second, "--json"]);
    let child: serde_json::Value = serde_json::from_slice(&child.stdout).unwrap();
    assert_eq!(child["data"]["parents"], serde_json::json!([oid]));
    let printed = show(&[&oid]);
    assert!(String::from_utf8(printed.stdout)
        .unwrap()
        .contains("first\n\nbody"));
    for bad in ["HEAD", &git(&["rev-parse", "HEAD^{tree}"])] {
        let refused = show(&[bad, "--json"]);
        assert!(!refused.status.success());
        let error: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
        assert!(error["data"].is_null());
        assert!(error["error"]["code"].is_string());
    }
}

#[test]
fn show_reports_prefix_encoding_and_commit_identity() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    run(&["init", "-q"]);
    let tree = run(&["mktree"]);
    let raw = format!("tree {tree}\nauthor Alice <a@example.invalid> 1700000000 +0000\ncommitter Bob <b@example.invalid> 1700000001 +0000\nencoding ISO-8859-1\n\n");
    let mut child = Command::new("git")
        .current_dir(dir.path())
        .args(["hash-object", "-t", "commit", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&[raw.as_bytes(), b"caf\xe9\n"].concat())
        .unwrap();
    let oid = String::from_utf8(child.wait_with_output().unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned();
    let show = |arg: &str, json: bool| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stw"));
        cmd.current_dir(dir.path()).args(["record", "show", arg]);
        if json {
            cmd.arg("--json");
        }
        cmd.output().unwrap()
    };
    let out = show(&oid[..8], true);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["data"]["oid"], oid);
    assert_eq!(doc["data"]["committer"], "Bob <b@example.invalid>");
    assert_eq!(doc["data"]["author_time"], 1700000000);
    assert_eq!(doc["data"]["message_exact"], false);
    let text = show(&oid[..8], false);
    let text = String::from_utf8_lossy(&text.stdout);
    assert!(
        text.contains("committer Bob") && text.contains("1700000000") && text.contains("not exact"),
        "{text}"
    );
}

#[test]
fn sha256_repository_is_named_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let init = Command::new("git")
        .current_dir(dir.path())
        .args(["init", "-q", "--object-format=sha256"])
        .output()
        .unwrap();
    assert!(init.status.success());
    let result = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir.path())
        .args(["record", "show", &"a".repeat(64), "--json"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    let text = String::from_utf8_lossy(&result.stdout);
    assert!(text.contains("SHA-256"), "{text}");
}

#[test]
fn show_marks_legacy_encoding_and_invalid_bytes_independently() {
    use std::io::Write;
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    assert!(Command::new("git")
        .current_dir(dir.path())
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    let tree = Command::new("git")
        .current_dir(dir.path())
        .arg("mktree")
        .output()
        .unwrap();
    let tree = String::from_utf8(tree.stdout).unwrap();
    for (encoding, message) in [
        ("encoding ISO-8859-1\n", b"ascii\n".as_slice()),
        ("", b"bad \xff\n".as_slice()),
    ] {
        let header = format!("tree {}\nauthor A <a@example.invalid> 1700000000 +0000\ncommitter B <b@example.invalid> 1700000001 +0000\n{encoding}\n", tree.trim());
        let mut child = Command::new("git")
            .current_dir(dir.path())
            .args(["hash-object", "-t", "commit", "-w", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(&[header.as_bytes(), message].concat())
            .unwrap();
        let oid = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(dir.path())
            .args(["record", "show", oid.trim(), "--json"])
            .output()
            .unwrap();
        assert!(result.status.success());
        let doc: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(doc["data"]["message_exact"], false, "{encoding:?}");
        assert_eq!(doc["data"]["text_exact"], false, "{encoding:?}");
    }
}

#[test]
fn ambiguous_prefix_lists_all_matching_objects() {
    let dir = tempfile::tempdir().unwrap();
    assert!(Command::new("git")
        .current_dir(dir.path())
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    let objects = dir.path().join(".git/objects/aa");
    std::fs::create_dir(&objects).unwrap();
    let first = format!("aaaa{}", "0".repeat(36));
    let second = format!("aaaa{}", "1".repeat(36));
    // Prefix enumeration only uses object names. These deliberately fake loose
    // entries let the test exercise ambiguity without generating collisions.
    std::fs::write(objects.join(&first[2..]), []).unwrap();
    std::fs::write(objects.join(&second[2..]), []).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir.path())
        .args(["record", "show", "aaaa", "--json"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(2));
    let doc: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(doc["writes"], serde_json::json!([]));
    let message = doc["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&first) && message.contains(&second),
        "{message}"
    );
}
