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
    let list = run(&ws, &["edits", "list"], 0);
    let list_rows = list["edits"].as_array().unwrap();
    assert_eq!(list_rows.len(), rows.as_array().unwrap().len());
    for (listed, status) in list_rows.iter().zip(rows.as_array().unwrap()) {
        for field in ["id", "ref", "oid"] {
            assert_eq!(listed[field], status[field], "{field}");
        }
    }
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
    std::fs::write(ws.join("unrelated"), "keep untracked\n").unwrap();
    run(&fx.path, &["edits", "restore", pin, "--dry-run"], 0);
    assert_eq!(git(&ws, &["status", "--porcelain"]), "?? unrelated");
    run(&fx.path, &["edits", "restore", pin], 0);
    assert_eq!(read(&ws, "unrelated"), "keep untracked\n");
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
    for args in [
        vec!["edits", "restore", pin, "--dry-run"],
        vec!["edits", "restore", pin],
    ] {
        let refused = run(&fx.path, &args, 2);
        assert_eq!(refused["error"]["code"], "worktree-missing", "{refused}");
        assert!(refused["error"]["next"]
            .as_str()
            .unwrap()
            .contains("stw change recover undo-6272616e6368"));
        assert_eq!(read(&ws, "keep"), "k\n");
    }
    let recovered = run(
        &fx.path,
        &["change", "recover", "undo-6272616e6368", pin],
        0,
    );
    let recovered = Path::new(recovered["data"]["items"][0]["worktree"].as_str().unwrap());
    assert_eq!(read(recovered, "keep"), "undo edits\n");
    assert_eq!(read(&ws, "keep"), "k\n");
    assert_eq!(read(&fx.path, "keep"), "k\n");
    run(&fx.path, &["edits", "drop", pin], 0);
    assert_eq!(git(&ws, &["for-each-ref", "refs/stw/autostash/"]), "");
}

fn restore_linked_pin_from_each_checkout(operation: &str) {
    for caller in ["main", "owner", "foreign"] {
        let fx = repo();
        let owner = fx.path.join("side");
        let foreign = fx.path.join("foreign");
        git(
            &fx.path,
            &[
                "worktree",
                "add",
                "-b",
                "side",
                owner.to_str().unwrap(),
                "HEAD",
            ],
        );
        git(
            &fx.path,
            &[
                "worktree",
                "add",
                "-b",
                "foreign",
                foreign.to_str().unwrap(),
                "HEAD",
            ],
        );
        std::fs::write(foreign.join("keep"), b"foreign work\n").unwrap();
        std::fs::write(foreign.join("sentinel"), b"foreign untracked\n").unwrap();
        let foreign_admin = Path::new(&git(&foreign, &["rev-parse", "--git-dir"])).to_path_buf();
        let foreign_index = std::fs::read(foreign_admin.join("index")).unwrap();
        std::fs::write(owner.join("keep"), b"saved staged\n").unwrap();
        git(&owner, &["add", "keep"]);
        std::fs::write(owner.join("keep"), b"saved unstaged\n").unwrap();
        let oid = git(&owner, &["stash", "create"]);
        let admin = git(&owner, &["rev-parse", "--git-dir"]);
        let key = Path::new(&admin).file_name().unwrap().to_str().unwrap();
        let key: String = key.bytes().map(|byte| format!("{byte:02x}")).collect();
        let pin =
            format!("refs/stw/autostash/{operation}-{key}/stash-20270101T120000Z-010203040506");
        git(&owner, &["update-ref", &pin, &oid]);
        git(
            &owner,
            &[
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                "keep",
            ],
        );
        let original_main = git(&fx.path, &["rev-parse", "HEAD"]);
        let main_index = std::fs::read(fx.path.join(".git/index")).unwrap();
        let original_foreign = git(&foreign, &["rev-parse", "HEAD"]);
        let from = match caller {
            "main" => &fx.path,
            "owner" => &owner,
            _ => &foreign,
        };
        let owner_id = format!("{operation}-{key}");
        let list = run(from, &["edits", "list"], 0);
        let listed = list["edits"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["ref"] == pin)
            .unwrap();
        assert_eq!(listed["origin"], "unverified", "{list}");
        assert_eq!(
            listed["recovery"],
            format!("stw change recover {owner_id} {pin}")
        );
        for args in [
            vec!["edits", "restore", &pin, "--dry-run"],
            vec!["edits", "restore", &pin],
        ] {
            let refused = run(from, &args, 2);
            assert_eq!(refused["error"]["code"], "worktree-missing", "{refused}");
            assert!(refused["error"]["next"]
                .as_str()
                .unwrap()
                .contains(&format!("stw change recover {owner_id} {pin}")));
            assert_eq!(read(&owner, "keep"), "k\n");
        }
        let recovered = run(from, &["change", "recover", &owner_id, &pin], 0);
        let recovered = Path::new(recovered["data"]["items"][0]["worktree"].as_str().unwrap());
        assert_eq!(git(recovered, &["show", ":keep"]), "saved staged");
        assert_eq!(
            std::fs::read(recovered.join("keep")).unwrap(),
            b"saved unstaged\n"
        );
        assert_eq!(read(&owner, "keep"), "k\n");
        assert_eq!(git(&owner, &["rev-parse", &pin]), oid);
        assert_eq!(git(&fx.path, &["rev-parse", "HEAD"]), original_main);
        assert_eq!(
            std::fs::read(fx.path.join(".git/index")).unwrap(),
            main_index
        );
        assert_eq!(git(&foreign, &["rev-parse", "HEAD"]), original_foreign);
        assert_eq!(
            std::fs::read(foreign.join("keep")).unwrap(),
            b"foreign work\n"
        );
        assert_eq!(
            std::fs::read(foreign.join("sentinel")).unwrap(),
            b"foreign untracked\n"
        );
        assert_eq!(
            std::fs::read(foreign_admin.join("index")).unwrap(),
            foreign_index
        );
    }
}

#[test]
fn sync_pin_finds_its_linked_owner_from_main_and_linked_checkouts() {
    restore_linked_pin_from_each_checkout("sync");
}

#[test]
fn undo_pin_finds_its_linked_owner_from_main_and_linked_checkouts() {
    restore_linked_pin_from_each_checkout("undo");
}

#[test]
fn a_linked_pin_cannot_be_redirected_to_a_foreign_worktree() {
    for operation in ["sync", "undo"] {
        let fx = repo();
        let owner = fx.path.join("side");
        let foreign = fx.path.join("foreign");
        git(
            &fx.path,
            &[
                "worktree",
                "add",
                "-b",
                "side",
                owner.to_str().unwrap(),
                "HEAD",
            ],
        );
        git(
            &fx.path,
            &[
                "worktree",
                "add",
                "-b",
                "foreign",
                foreign.to_str().unwrap(),
                "HEAD",
            ],
        );
        std::fs::write(owner.join("keep"), b"saved work\n").unwrap();
        let oid = git(&owner, &["stash", "create"]);
        let admin = git(&owner, &["rev-parse", "--git-dir"]);
        let key = Path::new(&admin).file_name().unwrap().to_str().unwrap();
        let key: String = key.bytes().map(|byte| format!("{byte:02x}")).collect();
        let pin =
            format!("refs/stw/autostash/{operation}-{key}/stash-20270101T120000Z-010203040506");
        git(&owner, &["update-ref", &pin, &oid]);
        git(&owner, &["restore", "keep"]);
        std::fs::write(foreign.join("keep"), b"foreign work\n").unwrap();
        let foreign_admin = Path::new(&git(&foreign, &["rev-parse", "--git-dir"])).to_path_buf();
        let foreign_index = std::fs::read(foreign_admin.join("index")).unwrap();
        let foreign_gitfile = std::fs::read(foreign.join(".git")).unwrap();
        std::fs::write(owner.join(".git"), foreign_gitfile).unwrap();
        let refused = run(&fx.path, &["edits", "restore", &pin], 2);
        assert_eq!(refused["error"]["code"], "worktree-missing", "{refused}");
        assert_eq!(std::fs::read(owner.join("keep")).unwrap(), b"k\n");
        assert_eq!(
            std::fs::read(foreign.join("keep")).unwrap(),
            b"foreign work\n"
        );
        assert_eq!(
            std::fs::read(foreign_admin.join("index")).unwrap(),
            foreign_index
        );
        assert_eq!(git(&fx.path, &["rev-parse", &pin]), oid);
    }
}
