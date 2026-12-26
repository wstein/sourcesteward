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
    let refusal = json(&ws, &["diff", "--since-review"], 1);
    assert!(refusal.to_string().contains("no-review"));
    assert_eq!(git(&ws, &["show-ref"]), refs);
}
