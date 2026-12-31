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
    assert_eq!(doc["tree"], git(&["rev-parse", "HEAD^{tree}"]));
    let child = show(&[&second, "--json"]);
    let child: serde_json::Value = serde_json::from_slice(&child.stdout).unwrap();
    assert_eq!(child["data"]["parents"], serde_json::json!([oid]));
    let printed = show(&[&oid]);
    assert!(String::from_utf8(printed.stdout)
        .unwrap()
        .contains("first\n\nbody"));
    for bad in ["HEAD", &oid[..8], &git(&["rev-parse", "HEAD^{tree}"])] {
        let refused = show(&[bad, "--json"]);
        assert!(!refused.status.success());
        let error: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
        assert!(error["data"].is_null());
        assert!(error["error"]["code"].is_string());
    }
}
