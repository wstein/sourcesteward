use super::change::{commit, fixture, git, json, start, stw};

#[test]
fn change_inspect_saved_range() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    let sha = commit(&ws, "a", "new\n", "first subject");
    commit(&ws, "b", "other\n", "second subject");
    json(&ws, &["save"], 0);
    let refs = git(&ws, &["show-ref"]);
    assert_eq!(
        stw(&fx.path, &["path", &id]).stdout,
        format!("{}\n", ws.display()).as_bytes()
    );
    let patch = stw(&ws, &["diff", "--", "a"]);
    let text = String::from_utf8(patch.stdout).unwrap();
    assert!(text.contains("+new") && !text.contains("+other"), "{text}");
    let log = json(&fx.path, &["log", &id], 0);
    assert_eq!(log["commits"][1]["oid"], sha);
    assert_eq!(log["commits"][0]["subject"], "second subject");
    let refusal = json(&ws, &["diff", "--since-review"], 2);
    assert!(refusal.to_string().contains("no-review"));
    assert_eq!(git(&ws, &["show-ref"]), refs);
}

#[test]
fn change_inspect_protects_control_bytes_and_keeps_raw_patch_bytes() {
    let fx = fixture();
    let (id, ws) = start(&fx.path);
    commit(&ws, "controls", "\x1b[31mred\x1b]0;title\x07\n", "controls");
    std::fs::write(ws.join("latin"), b"caf\xe9\n").unwrap();
    std::fs::write(ws.join("binary"), b"\x00hello\xff").unwrap();
    git(&ws, &["add", "-N", "."]);
    json(&ws, &["commit", "-m", "binary"], 0);
    json(&ws, &["save"], 0);
    let shown = stw(&ws, &["diff"]);
    assert!(shown.status.success());
    assert!(!shown.stdout.contains(&27) && !shown.stdout.contains(&7));
    let raw = stw(&ws, &["diff", "--raw"]);
    assert!(raw.status.success(), "{raw:?}");
    assert!(raw.stdout.windows(4).any(|s| s == b"caf\xe9"));
    assert!(raw.stdout.contains(&27));
    let doc = json(&ws, &["diff"], 0);
    use base64::Engine;
    assert_eq!(doc["encoding"], "base64");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(doc["diff"].as_str().unwrap())
            .unwrap(),
        raw.stdout
    );
    let utf8: serde_json::Value =
        serde_json::from_slice(&stw(&ws, &["diff", "--json", "--", "controls"]).stdout).unwrap();
    assert_eq!(utf8["encoding"], "utf-8");
    assert!(utf8["diff"].as_str().unwrap().contains('\x1b'));
    std::fs::write(ws.join(".gitattributes"), "* -diff\n").unwrap();
    let dirty = stw(&ws, &["diff", "--raw"]);
    assert_eq!(dirty.stdout, raw.stdout);
    assert_eq!(stw(&fx.path, &["diff", &id, "--raw"]).stdout, raw.stdout);
    let patch = fx.path.join("patch");
    std::fs::write(&patch, raw.stdout).unwrap();
    git(&fx.path, &["apply", "--check", "patch"]);
    git(&fx.path, &["apply", "patch"]);
    assert_eq!(
        std::fs::read(fx.path.join("binary")).unwrap(),
        b"\x00hello\xff"
    );
    assert_eq!(std::fs::read(fx.path.join("latin")).unwrap(), b"caf\xe9\n");
}
