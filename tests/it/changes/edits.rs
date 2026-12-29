//! Edits kept aside after replay remain attached to their own checkout.
use super::change::{git, json as change};
use super::change_rebase::{read, repo, saved, upstream};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn run(dir: &Path, args: &[&str], code: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(dir)
        .env("STW_ACTOR", "script")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

#[test]
fn edits_report_the_conflicting_layer_and_restore_both_on_a_compatible_head() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "work", "saved\n");
    upstream(&fx, "f", "their change\n");
    std::fs::write(ws.join("keep"), "index\n").unwrap();
    git(&ws, &["add", "keep"]);
    std::fs::write(ws.join("keep"), "worktree\n").unwrap();
    std::fs::write(ws.join("f"), "my edit\n").unwrap();
    let moved = change(&fx.path, &["rebase", &id, "--autostash"], 0);
    let pin = moved["autostash"][0]["kept"].as_str().unwrap();
    let oid = git(&ws, &["rev-parse", pin]);
    let status = run(
        &fx.path,
        &["status", "--root", fx.path.to_str().unwrap(), "--offline"],
        0,
    );
    let codes = status["data"]["repos"][0]["attention"].as_array().unwrap();
    assert!(codes.iter().any(|code| code == "unsaved"), "{status}");
    assert!(!codes.iter().any(|code| code == "edits-kept"), "{status}");
    let rows = &status["data"]["repos"][0]["edits"];
    assert_eq!(rows[0]["id"], id, "{status}");
    assert_eq!(rows[0]["ref"], pin);
    assert_eq!(rows[0]["oid"], oid);
    assert_eq!(run(&ws, &["edits", "list"], 0)["edits"], *rows);
    let normal = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["status", "--root", fx.path.to_str().unwrap(), "--offline"])
        .output()
        .unwrap();
    assert!(normal.status.success(), "{normal:?}");
    assert!(String::from_utf8(normal.stdout)
        .unwrap()
        .contains(&format!("stw edits restore {pin} --dry-run")));
    let plan = run(&fx.path, &["edits", "restore", pin, "--dry-run"], 0);
    assert_eq!(plan["conflicts"], serde_json::json!(["f"]), "{plan}");
    let failed = run(&fx.path, &["edits", "restore", pin], 2);
    assert_eq!(failed["error"]["code"], "edits-conflict");
    assert!(
        failed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("file: f"),
        "{failed}"
    );
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    assert_eq!(read(&ws, "f"), "their change\n");
    assert_eq!(git(&ws, &["rev-parse", pin]), oid);
    // A later upstream commit removes the overlap, but the new head is still different.
    git(&fx.path, &["revert", "--no-edit", "HEAD"]);
    upstream(&fx, "other", "new file\n");
    change(&fx.path, &["rebase", &id], 0);
    let head = git(&ws, &["rev-parse", "HEAD"]);
    std::fs::write(ws.join("keep"), "later edit\n").unwrap();
    let dirty = run(&fx.path, &["edits", "restore", pin], 2);
    assert_eq!(dirty["error"]["code"], "uncommitted-work", "{dirty}");
    assert_eq!(read(&ws, "keep"), "later edit\n");
    git(&ws, &["restore", "keep"]);
    run(&fx.path, &["edits", "restore", pin, "--dry-run"], 0);
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    run(&fx.path, &["edits", "restore", pin], 0);
    assert_eq!(read(&ws, "f"), "my edit\n");
    assert_eq!(read(&ws, "keep"), "worktree\n");
    assert_eq!(git(&ws, &["show", ":keep"]), "index");
    assert_eq!(read(&ws, "other"), "new file\n");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&ws, &["rev-parse", pin]), oid);
    run(&fx.path, &["edits", "drop", pin], 0);
    assert_eq!(
        run(&ws, &["edits", "list"], 0)["edits"],
        serde_json::json!([])
    );
    assert_eq!(read(&ws, "keep"), "worktree\n");
    run(&ws, &["edits", "drop", "refs/heads/main"], 2);
    assert!(!git(&ws, &["rev-parse", "refs/heads/main"]).is_empty());
}

#[test]
fn edits_guard_the_owner_and_ignored_files_even_when_added_only_to_the_index() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "work", "saved\n");
    std::fs::write(ws.join("hidden"), "staged\n").unwrap();
    git(&ws, &["add", "hidden"]);
    std::fs::remove_file(ws.join("hidden")).unwrap();
    std::fs::write(ws.join("f"), "my edit\n").unwrap();
    let oid = git(&ws, &["stash", "create"]);
    let pin = format!("refs/stw/autostash/{id}/stash-20261226T120000Z-010203040506");
    git(&ws, &["update-ref", &pin, &oid]);
    git(&ws, &["reset", "--hard", "HEAD"]);
    let claim = super::local_review_autocarry::run;
    claim(&ws, "alice", &["claim", &id], 0);
    for action in ["restore", "drop"] {
        let no = claim(&ws, "bob", &["edits", action, &pin], 2);
        assert_eq!(no["error"]["code"], "claimed-by-other", "{no}");
        assert_eq!(git(&ws, &["rev-parse", &pin]), oid);
    }
    std::fs::write(fx.path.join(".git/info/exclude"), "hidden\n").unwrap();
    std::fs::write(ws.join("hidden"), "private\n").unwrap();
    let no = claim(&ws, "alice", &["edits", "restore", &pin], 2);
    assert_eq!(no["error"]["code"], "untracked-in-the-way", "{no}");
    assert_eq!(read(&ws, "hidden"), "private\n");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    assert_eq!(git(&ws, &["rev-parse", &pin]), oid);
}

#[test]
fn edits_restore_an_undo_pin_only_in_its_branch_checkout() {
    let fx = repo();
    let ws = fx.path.join("branch");
    git(
        &fx.path,
        &["worktree", "add", "-b", "other", ws.to_str().unwrap()],
    );
    std::fs::write(ws.join("keep"), "undo edits\n").unwrap();
    let oid = git(&ws, &["stash", "create"]);
    let pin = "refs/stw/autostash/undo-6272616e6368/sync-20261226T104500Z-123456abcdef-stash-20261226T125000Z-aabbccddeeff";
    git(&ws, &["update-ref", pin, &oid]);
    git(&ws, &["restore", "keep"]);
    let preview = run(&fx.path, &["edits", "restore", pin, "--dry-run"], 0);
    assert_eq!(
        preview["worktree"],
        ws.canonicalize().unwrap().to_str().unwrap()
    );
    run(&fx.path, &["edits", "restore", pin], 0);
    assert_eq!(read(&ws, "keep"), "undo edits\n");
    assert_eq!(read(&fx.path, "keep"), "k\n");
    run(&fx.path, &["edits", "drop", pin], 0);
    assert_eq!(git(&ws, &["for-each-ref", "refs/stw/autostash/"]), "");
}
