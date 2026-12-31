//! `stw change rebase`: the saved commits on a new base, with a conflict kept as data.
use super::change::retarget;
use std::path::PathBuf;

use serde_json::Value;

use super::change::{commit, git, json as change, start, stw};
use crate::common::{stw_stdout, tree_snapshot, Fx};

pub(super) const FILE: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\n";

pub(super) fn repo() -> Fx {
    let fx = Fx::new();
    git(&fx.path, &["checkout", "-q", "-B", "main"]);
    for (name, content) in [("f", FILE), ("b", "\0base"), ("keep", "k\n")] {
        std::fs::write(fx.path.join(name), content).unwrap();
    }
    git(&fx.path, &["add", "-A"]);
    git(&fx.path, &["commit", "-qm", "base"]);
    fx
}

/// A saved change that puts `content` into `file`.
pub(super) fn saved(fx: &Fx, file: &str, content: &str) -> (String, PathBuf, String) {
    let (id, ws) = start(&fx.path);
    let head = commit(&ws, file, content, "Work");
    change(&ws, &["save", &id], 0);
    (id, ws, head)
}

pub(super) fn upstream(fx: &Fx, file: &str, content: &str) -> String {
    commit(&fx.path, file, content, "Upstream")
}

pub(super) fn text(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

pub(super) fn read(ws: &std::path::Path, file: &str) -> String {
    std::fs::read_to_string(ws.join(file)).unwrap()
}

#[test]
fn a_clean_rebase_moves_the_change_and_the_plan_writes_nothing() {
    let fx = repo();
    let (id, ws, head) = saved(&fx, "work", "work\n");
    let main = upstream(&fx, "up", "up\n");
    let before = tree_snapshot(&fx.path);
    let plan = change(&fx.path, &["rebase", &id, "--dry-run"], 0);
    assert_eq!(plan["outcome"], "planned", "{plan}");
    assert_eq!(plan["conflicted"], false, "{plan}");
    assert_eq!(tree_snapshot(&fx.path), before);

    let done = change(&fx.path, &["rebase", &id], 0);
    let new = done["head"].as_str().unwrap();
    assert_ne!(new, head, "{done}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), new);
    assert_eq!(git(&ws, &["rev-parse", "HEAD~1"]), main);
    assert_eq!(read(&ws, "up"), "up\n");
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["base"], main.as_str(), "{shown}");
    let again = change(&fx.path, &["rebase", &id], 0);
    assert_eq!(again["disposition"], "unchanged", "{again}");
}

#[test]
fn rebase_refuses_a_repeated_head_after_undo() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "work", "work\n");
    upstream(&fx, "up", "up\n");
    let target = "release/cost$USD";
    git(&fx.path, &["branch", target]);
    let first = change(&fx.path, &["rebase", &id, "--onto", target], 0)["head"]
        .as_str()
        .unwrap()
        .to_owned();
    undo(&ws, "undo");
    let raw = git(&fx.path, &["cat-file", "commit", &first]);
    let committer = raw
        .lines()
        .find(|line| line.starts_with("committer "))
        .unwrap();
    let (identity, zone) = committer.rsplit_once(' ').unwrap();
    let (identity, _) = identity.rsplit_once(' ').unwrap();
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let file = fx.path.join(".git/earlier-rebase-head");
    let mut previous = Vec::new();
    for second in start..start + 90 {
        std::fs::write(
            &file,
            format!(
                "{}\n",
                raw.replace(committer, &format!("{identity} {second} {zone}"))
            ),
        )
        .unwrap();
        previous.push(git(
            &fx.path,
            &["hash-object", "-t", "commit", "-w", file.to_str().unwrap()],
        ));
    }
    let meta_ref = format!("refs/stw/changes/{id}/meta");
    let mut record: Value =
        serde_json::from_str(&git(&fx.path, &["cat-file", "blob", &meta_ref])).unwrap();
    let facts = record["facts"].as_array_mut().unwrap();
    let at = facts
        .iter()
        .position(|f| f["k"] == "edge" && f["new"] == first)
        .unwrap();
    let mut from = facts[at]["old"].as_str().unwrap().to_owned();
    let mut number = facts
        .iter()
        .filter_map(|f| f["number"].as_u64())
        .max()
        .unwrap_or(0);
    let mut history = Vec::new();
    for to in previous.iter().filter(|oid| **oid != first) {
        number += 1;
        history.push(serde_json::json!({"k":"edge", "kind":"amend", "old":from, "new":to, "number":number, "at":1}));
        from = to.clone();
    }
    facts[at]["old"] = serde_json::json!(from);
    facts.splice(at..at, history);
    std::fs::write(&file, record.to_string()).unwrap();
    let blob = git(&fx.path, &["hash-object", "-w", file.to_str().unwrap()]);
    git(&fx.path, &["update-ref", &meta_ref, &blob]);
    for args in [
        vec!["rebase", &id, "--onto", target, "--dry-run"],
        vec!["rebase", &id, "--onto", target],
    ] {
        let refused = change(&fx.path, &args, 2);
        assert_eq!(refused["error"]["code"], "head-seen-before", "{refused}");
        assert_eq!(refused["writes"], serde_json::json!([]), "{refused}");
        assert_eq!(
            refused["error"]["next"],
            format!("stw change rebase {id} --onto 'refs/heads/{target}'"),
            "{refused}"
        );
    }
}

#[test]
fn a_repeated_target_head_does_not_suggest_retrying_an_empty_rebase() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\n");
    std::fs::write(
        fx.path.join("f"),
        "ONE\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n",
    )
    .unwrap();
    git(&fx.path, &["add", "f"]);
    git(&fx.path, &["commit", "-qm", "Upstream contains the work"]);
    let target = git(&fx.path, &["rev-parse", "HEAD"]);
    let done = change(&fx.path, &["rebase", &id], 0);
    assert_eq!(done["head"], target, "{done}");
    undo(&ws, "undo");
    for args in [vec!["rebase", &id, "--dry-run"], vec!["rebase", &id]] {
        let refused = change(&fx.path, &args, 2);
        assert_eq!(refused["error"]["code"], "head-seen-before", "{refused}");
        assert_eq!(refused["writes"], serde_json::json!([]), "{refused}");
        assert_eq!(
            refused["error"]["next"],
            format!("stw change show {id}"),
            "{refused}"
        );
        assert!(
            !refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Retry"),
            "{refused}"
        );
        let output = stw(&fx.path, &args);
        assert_eq!(output.status.code(), Some(2));
        let human = text(&output);
        assert!(human.contains(&format!("stw change show {id}")), "{human}");
        assert!(!human.contains("Retry"), "{human}");
    }
    assert!(stw(&fx.path, &["show", &id]).status.success());
}

/// Moving d/e out on main leaves d/f untouched. The Change replaces d by a file.
fn replaced_folder() -> (Fx, String, PathBuf) {
    let fx = repo();
    std::fs::create_dir(fx.path.join("d")).unwrap();
    std::fs::write(fx.path.join("d/e"), FILE).unwrap();
    commit(&fx.path, "d/f", "a\nb\nc\nd\ne\n", "Folder");
    let (id, ws) = start(&fx.path);
    git(&ws, &["rm", "-qr", "d"]);
    commit(&ws, "d", "now a file\n", "Replace folder");
    change(&ws, &["save", &id], 0);
    git(&fx.path, &["mv", "d/e", "moved"]);
    git(&fx.path, &["commit", "-qm", "Move e"]);
    (fx, id, ws)
}

#[test]
fn a_change_to_the_deleted_file_still_reports_modify_delete() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    git(&ws, &["rm", "-q", "f"]);
    commit(&ws, "other", "work\n", "Delete f");
    change(&ws, &["save", &id], 0);
    upstream(&fx, "f", "changed\n");
    let done = change(&fx.path, &["rebase", &id], 0);
    assert_eq!(done["conflicts"][0]["kind"], "modify-delete", "{done}");
}

#[test]
fn the_folder_blocks_a_deletion_in_the_plan_and_record() {
    let (fx, id, ws) = replaced_folder();
    let shown = text(&stw(&fx.path, &["rebase", &id, "--dry-run"]));
    assert!(
        shown.contains("d/f: keeping the folder would undo the deletion"),
        "{shown}"
    );
    let done = change(&fx.path, &["rebase", &id], 0);
    let row = done["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == "d/f")
        .unwrap();
    assert_eq!(row["kind"], "blocked-deletion", "{done}");
    assert_eq!(read(&ws, "d/f"), "a\nb\nc\nd\ne\n");
    let event = format!("refs/stw/data/conflicts/{id}:000001.json");
    let record: Value = serde_json::from_str(&git(&fx.path, &["show", &event])).unwrap();
    let path = record["paths"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == "d/f")
        .unwrap();
    assert_eq!(path["kind"], "modify-delete", "{record}");
}

#[test]
fn the_folder_no_longer_blocks_a_deletion_after_the_file_returns() {
    let (fx, id, ws) = replaced_folder();
    git(&ws, &["rm", "-q", "d"]);
    std::fs::create_dir(ws.join("d")).unwrap();
    commit(&ws, "d/f", "back\n", "Bring the file back");
    change(&ws, &["save", &id], 0);
    let done = change(&fx.path, &["rebase", &id], 0);
    let row = done["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["path"] == "d/f")
        .unwrap();
    assert_eq!(row["kind"], "modify-delete", "{done}");
    let own = row["own_version"].as_str().unwrap();
    assert_eq!(git(&fx.path, &["cat-file", "-p", own]), "back");
}

#[test]
fn a_conflict_is_kept_and_blocks_the_landing() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    let out = stw(&fx.path, &["rebase", &id]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let shown = text(&out);
    assert!(
        shown.contains(&format!("{id}: rebased, 1 conflict onto main")),
        "{shown}"
    );
    assert!(
        shown.contains("f: both versions are in marker blocks"),
        "{shown}"
    );
    let file = read(&ws, "f");
    assert!(file.contains("STW conflict 1 of 1"), "{file}");
    assert!(file.contains("mine") && file.contains("upstream"), "{file}");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    let refused = change(&fx.path, &["land", &id, "--into", "main"], 2);
    assert_eq!(refused["error"]["code"], "conflicted", "{refused}");
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!(["f"]),
        "{shown}"
    );
    assert!(text(&stw(&fx.path, &["show", &id])).contains("conflict in"));
    let root = fx.path.to_str().unwrap();
    let status = stw_stdout(&["status", "--root", root, "--offline"]);
    assert!(status.contains("conflict in f"), "{status}");
    // a view is not replayed again
    upstream(&fx, "more", "more\n");
    let again = change(&fx.path, &["rebase", &id], 2);
    assert_eq!(again["error"]["code"], "conflicted", "{again}");
}

#[test]
fn a_version_that_is_in_no_file_is_named_with_the_way_to_see_it() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "b", "\0mine");
    upstream(&fx, "b", "\0upstream");
    let done = change(&fx.path, &["rebase", &id], 0);
    assert_eq!(read(&ws, "b"), "\0upstream");
    let row = &done["conflicts"][0];
    assert_eq!(
        (&row["path"], &row["in_worktree"]),
        (&Value::from("b"), &Value::from(false)),
        "{done}"
    );
    let own = row["own_version"].as_str().unwrap();
    assert_eq!(git(&fx.path, &["cat-file", "-p", own]), "\0mine");
    let fx = repo();
    let (id, _ws, _) = saved(&fx, "b", "\0mine");
    upstream(&fx, "b", "\0upstream");
    let shown = text(&stw(&fx.path, &["rebase", &id]));
    assert!(
        shown.contains("YOUR version is NOT in the worktree: git show "),
        "{shown}"
    );
}

#[test]
fn rebase_autostash_reapplies_the_index_and_the_unstaged_diff_and_does_not_touch_the_stash_list() {
    let fx = repo();
    let (id, ws, head) = saved(&fx, "work", "saved\n");
    let new = upstream(&fx, "up", "also here\n");
    std::fs::write(ws.join("f"), "stage only\n").unwrap();
    git(&ws, &["add", "f"]);
    std::fs::write(ws.join("f"), "after staging\n").unwrap();
    std::fs::write(ws.join("untracked"), "loose\n").unwrap();
    let existing = git(&ws, &["stash", "create"]);
    git(&ws, &["stash", "store", "-m", "fixture", &existing]);
    let reflog = git(&ws, &["reflog", "show", "--format=%H %gs", "refs/stash"]);
    let top = git(&ws, &["rev-parse", "HEAD"]);
    let refused = change(&fx.path, &["rebase", &id, "--no-autostash"], 2);
    assert_eq!(refused["error"]["code"], "uncommitted-work", "{refused}");
    let before = tree_snapshot(&fx.path);
    change(&fx.path, &["rebase", &id, "--autostash", "--dry-run"], 0);
    assert_eq!(before, tree_snapshot(&fx.path));
    let moved = change(&fx.path, &["rebase", &id, "--autostash"], 0);
    assert_ne!(moved["head"], head, "{moved}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD^"]), new);
    assert_eq!(git(&ws, &["show", ":f"]), "stage only");
    assert_eq!(read(&ws, "f"), "after staging\n");
    assert_eq!(read(&ws, "untracked"), "loose\n");
    assert_eq!(
        git(&ws, &["show", "HEAD:f"]),
        git(&fx.path, &["show", &format!("{top}:f")])
    );
    assert_eq!(
        git(&ws, &["reflog", "show", "--format=%H %gs", "refs/stash"]),
        reflog
    );
    assert_eq!(git(&ws, &["rev-parse", "refs/stash"]), existing);

    assert_eq!(git(&ws, &["for-each-ref", "refs/stw/autostash/"]), "");
}

#[test]
fn recover_drop_checks_the_change_owner_and_prints_the_original_oid() {
    use super::local_review_autocarry::run;
    let fx = repo();
    let (id, ws, _) = saved(&fx, "work", "saved\n");
    run(&ws, "alice", &["claim", &id], 0);
    std::fs::write(ws.join("f"), "edits\n").unwrap();
    let oid = git(&ws, &["stash", "create"]);
    let pin = format!("refs/stw/autostash/{id}/stash-20261226T120000Z-010203040506");
    git(&ws, &["update-ref", &pin, &oid]);
    let drop = ["change", "recover", &id, "--drop", &pin];
    let no = run(&ws, "bob", &drop, 2);
    assert_eq!(no["error"]["code"], "claimed-by-other", "{no}");
    assert_eq!(git(&ws, &["rev-parse", &pin]), oid);
    let list = run(&ws, "bob", &["change", "recover", &id, "--list"], 0);
    assert_eq!(
        list["data"]["items"][0]["changes"][0]["pins"][0]["oid"],
        oid
    );
    let restored = run(&ws, "bob", &["change", "recover", &id], 0);
    assert_eq!(restored["data"]["items"][0]["changes"][0]["ref"], pin);
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .env("STW_AGENT", "alice")
        .args(drop)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let line = String::from_utf8(out.stdout).unwrap();
    assert!(line.contains(&pin) && line.contains(&oid), "{line}");
    assert_eq!(git(&ws, &["for-each-ref", "refs/stw/autostash/"]), "");
}

#[test]
fn recover_a_partial_checkout_names_the_files_left_for_inspection() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "work", "saved\n");
    std::fs::write(ws.join("f"), "my edit\n").unwrap();
    let oid = git(&ws, &["stash", "create"]);
    let suffix = "stash-20261226T120000Z-010203040506";
    let pin = format!("refs/stw/autostash/{id}/{suffix}");
    git(&ws, &["update-ref", &pin, &oid]);
    let dir = fx
        .path
        .canonicalize()
        .unwrap()
        .join(".worktrees")
        .join(format!("stw-recover-{suffix}"));
    let path = super::change::fake_git(
        &fx.path,
        &format!(
            r#"case "$*" in *'worktree add'*) echo partial > '{}/left'; exit 1;; esac"#,
            dir.display()
        ),
    );
    let failed = super::change::json_with_path(&ws, &["recover", &id], &path, 1);
    let message = failed["error"]["message"].as_str().unwrap();
    assert!(
        message.contains(&format!("inspect {}", dir.display())),
        "{failed}"
    );
    assert_eq!(read(&dir, "left"), "partial\n");
    assert_eq!(git(&ws, &["rev-parse", &pin]), oid);
}

#[test]
fn recover_a_missing_registered_checkout_leaves_no_empty_path_and_gives_a_way_back() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "work", "saved\n");
    std::fs::write(ws.join("f"), "my edit\n").unwrap();
    let oid = git(&ws, &["stash", "create"]);
    let pin = format!("refs/stw/autostash/{id}/stash-20261226T120000Z-010203040506");
    git(&ws, &["update-ref", &pin, &oid]);
    let first = change(&ws, &["recover", &id], 0);
    let worktree = PathBuf::from(
        first["data"]["items"][0]["changes"][0]["worktree"]
            .as_str()
            .unwrap(),
    );
    // The fixture's temporary directory may use a symlink (macOS /var).
    let expected_root = fx.path.canonicalize().unwrap().join(".worktrees");
    assert!(
        worktree.starts_with(&expected_root),
        "{worktree:?} outside {expected_root:?}"
    );
    let blocked = change(&ws, &["recover", &id], 2);
    let why = blocked["error"]["message"].as_str().unwrap();
    assert!(
        why.contains("git worktree remove")
            && why.contains("stw change recover")
            && why.contains("pin"),
        "{blocked}"
    );
    assert_eq!(read(&worktree, "f"), "my edit\n");
    // Simulate a user removing only this disposable recovery checkout.
    std::fs::remove_dir_all(&worktree).unwrap();
    let failed = change(&ws, &["recover", &id], 1);
    assert_eq!(failed["error"]["code"], "recovery-failed", "{failed}");
    assert!(!worktree.exists(), "{failed}");
    let message = failed["error"]["message"].as_str().unwrap();
    assert!(message.contains("git worktree list"), "{failed}");
    assert!(
        message.contains(&format!("stw change recover {id} {pin}")),
        "{failed}"
    );
    assert!(
        !message.contains(&format!("inspect {}", worktree.display())),
        "{failed}"
    );
    assert_eq!(git(&ws, &["rev-parse", &pin]), oid);
    git(&ws, &["worktree", "remove", worktree.to_str().unwrap()]);
    let restored = change(&ws, &["recover", &id], 0);
    assert_eq!(restored["data"]["items"][0]["changes"][0]["ref"], pin);
    assert_eq!(read(&worktree, "f"), "my edit\n");
}

#[test]
fn recover_rejects_a_commit_that_is_not_a_stash_before_creating_a_worktree() {
    let fx = repo();
    let (id, ws, head) = saved(&fx, "work", "work\n");
    let name = format!("refs/stw/autostash/{id}/stash-20261226T120000Z-010203040506");
    git(&ws, &["update-ref", &name, &head]);
    let before = git(&ws, &["worktree", "list", "--porcelain"]);
    let refused = change(&ws, &["recover", &id], 2);
    assert_eq!(refused["error"]["code"], "invalid-autostash", "{refused}");
    assert_eq!(git(&ws, &["worktree", "list", "--porcelain"]), before);
    assert_eq!(git(&ws, &["rev-parse", &name]), head);
}

#[test]
fn recover_lists_undo_pins_and_ignores_names_outside_the_private_format() {
    let fx = repo();
    let (_, ws, _) = saved(&fx, "work", "saved\n");
    std::fs::write(ws.join("f"), "undo edits\n").unwrap();
    let oid = git(&ws, &["stash", "create"]);
    let name =
        "refs/stw/autostash/undo/sync-20261226T104500Z-baad-stash-20261226T125000Z-aabbccddeeff";
    let other = "refs/stw/autostash/undo/unrelated";
    for pin in [name, other] {
        git(&ws, &["update-ref", pin, &oid]);
    }
    let list = change(&fx.path, &["recover", "undo", "--list"], 0);
    assert_eq!(list["data"]["items"][0]["changes"], serde_json::json!([]));
    assert_eq!(
        list["data"]["items"][0]["pins"].as_array().unwrap().len(),
        1,
        "{list}"
    );
    assert_eq!(list["data"]["items"][0]["pins"][0]["ref"], name);
    change(&ws, &["recover", "undo", "--drop", other], 2);
    let restored = change(&ws, &["recover", "undo"], 0);
    let recovered = PathBuf::from(restored["data"]["items"][0]["worktree"].as_str().unwrap());
    assert_eq!(read(&recovered, "f"), "undo edits\n");
    assert_eq!(git(&ws, &["rev-parse", other]), oid);
    assert_eq!(git(&ws, &["rev-parse", name]), oid);
}

#[test]
fn recover_lists_the_latest_pin_keeps_the_source_and_drops_only_the_named_ref() {
    let fx = repo();
    let (id, ws, head) = saved(&fx, "work", "work\n");
    let (other, _) = start(&fx.path);
    let pin = |stamp: &str, edit: &str| {
        std::fs::write(ws.join("f"), format!("index {edit}\n")).unwrap();
        git(&ws, &["add", "f"]);
        std::fs::write(ws.join("f"), format!("file {edit}\n")).unwrap();
        let oid = git(&ws, &["stash", "create"]);
        let name = format!("refs/stw/autostash/{id}/stash-20261226T1200{stamp}Z-0123456789ab");
        git(&ws, &["update-ref", &name, &oid]);
        name
    };
    let older = pin("01", "old");
    let newer = pin("02", "new");
    let before = git(&ws, &["status", "--porcelain"]);
    let list = change(&ws, &["recover", &id, "--list"], 0);
    assert_eq!(
        list["data"]["items"][0]["changes"][0]["pins"][0]["ref"], newer,
        "{list}"
    );
    assert_eq!(
        list["data"]["items"][0]["changes"][0]["pins"][1]["ref"],
        older
    );
    assert_eq!(
        list["data"]["items"][0]["changes"][0]["pins"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(list["writes"].as_array().unwrap().is_empty());
    let restored = change(&fx.path, &["recover", &id[..5]], 0);
    assert_eq!(restored["data"]["items"][0]["changes"][0]["ref"], newer);
    let path = PathBuf::from(
        restored["data"]["items"][0]["changes"][0]["worktree"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(git(&path, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&path, &["show", ":f"]), "index new");
    assert_eq!(read(&path, "f"), "file new\n");
    assert_eq!(git(&path, &["branch", "--show-current"]), "");
    assert_eq!(git(&ws, &["status", "--porcelain"]), before);
    assert_eq!(git(&ws, &["show", ":f"]), "index new");
    assert_eq!(read(&ws, "f"), "file new\n");
    std::fs::write(path.join("f"), "changed after recovery\n").unwrap();
    change(&ws, &["recover", &id], 2);
    assert_eq!(read(&path, "f"), "changed after recovery\n");
    let previous = change(&ws, &["recover", &id, &older], 0);
    let copy = PathBuf::from(
        previous["data"]["items"][0]["changes"][0]["worktree"]
            .as_str()
            .unwrap(),
    );
    assert_eq!(git(&copy, &["show", ":f"]), "index old");
    assert_eq!(read(&copy, "f"), "file old\n");
    for invalid in [&other[..], "refs/heads/main", &older[..older.len() - 2]] {
        let args = if invalid == other {
            vec!["recover", invalid, "--drop", &older]
        } else {
            vec!["recover", &id, "--drop", invalid]
        };
        change(&ws, &args, 2);
    }
    assert_eq!(
        git(&ws, &["rev-parse", &older]),
        git(&ws, &["rev-parse", &format!("{older}^0")])
    );
    change(&ws, &["recover", &id, "--drop", &older], 0);
    assert_eq!(
        git(
            &ws,
            &["for-each-ref", "--format=%(refname)", "refs/stw/autostash/"]
        ),
        newer
    );
    assert_eq!(read(&copy, "f"), "file old\n");
    assert_eq!(git(&ws, &["stash", "list"]), "");
}

#[test]
fn recover_refuses_an_ambiguous_second_and_an_existing_empty_directory() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "work", "work\n");
    std::fs::write(ws.join("f"), "unsaved\n").unwrap();
    let oid = git(&ws, &["stash", "create"]);
    let suffix = "stash-20261226T120000Z-0123456789ab";
    let pin = format!("refs/stw/autostash/{id}/{suffix}");
    let other = format!("refs/stw/autostash/{id}/stash-20261226T120000Z-ffffffffffff");
    for name in [&pin, &other] {
        git(&ws, &["update-ref", name, &oid]);
    }
    let refused = change(&ws, &["recover", &id], 2);
    assert_eq!(refused["error"]["code"], "ambiguous-autostash", "{refused}");
    let dir = fx
        .path
        .join(".worktrees")
        .join(format!("stw-recover-{suffix}"));
    std::fs::create_dir(&dir).unwrap();
    let blocked = change(&ws, &["recover", &id, &pin], 2);
    assert_eq!(blocked["error"]["code"], "recovery-exists", "{blocked}");
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none());
    assert_eq!(git(&ws, &["rev-parse", &pin]), oid);
}

#[test]
fn rebase_autostash_prints_a_runnable_recovery_line() {
    let fx = repo();
    let (id, ws, old) = saved(&fx, "work", "work\n");
    upstream(&fx, "f", "incoming\n");
    std::fs::write(ws.join("f"), "stage\n").unwrap();
    git(&ws, &["add", "f"]);
    std::fs::write(ws.join("f"), "edit\n").unwrap();
    let out = stw(&fx.path, &["rebase", &id, "--autostash"]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let line = text
        .lines()
        .find(|line| line.trim_start().starts_with("stw change recover "))
        .unwrap_or_else(|| panic!("{text}"));
    let cwd = fx.path.join("recover here");
    std::fs::create_dir(&cwd).unwrap();
    let recovered = super::change::recover_from_line(&cwd, line);
    assert_eq!(git(&recovered, &["rev-parse", "HEAD"]), old);
    assert_eq!(git(&recovered, &["show", ":f"]), "stage");
    assert_eq!(read(&recovered, "f"), "edit\n");
}

#[test]
fn rebase_autostash_retains_the_original_layers_on_each_conflict_and_names_the_way_back() {
    let fx = repo();
    let (id, ws, old) = saved(&fx, "work", "work\n");
    let mut previous = Vec::new();
    for round in ["first", "second"] {
        let saved = git(&ws, &["rev-parse", "HEAD"]);
        let incoming = format!("changed on main {round}\n");
        upstream(&fx, "f", &incoming);
        std::fs::write(ws.join("keep"), format!("staged {round}\n")).unwrap();
        git(&ws, &["add", "keep"]);
        std::fs::write(ws.join("keep"), format!("unstaged {round}\n")).unwrap();
        std::fs::write(ws.join("f"), format!("my answer {round}\n")).unwrap();
        let moved = change(&fx.path, &["rebase", &id, "--autostash"], 0);
        let backup = moved["autostash"][0]["kept"]
            .as_str()
            .unwrap_or_else(|| panic!("{moved}"));
        assert!(
            backup.starts_with(&format!("refs/stw/autostash/{id}/")),
            "{moved}"
        );
        assert_eq!(git(&ws, &["rev-parse", &format!("{backup}^1")]), saved);
        assert_eq!(
            git(&ws, &["show", &format!("{backup}^2:keep")]),
            format!("staged {round}")
        );
        assert_eq!(
            git(&ws, &["show", &format!("{backup}:keep")]),
            format!("unstaged {round}")
        );
        assert_eq!(
            git(&ws, &["show", &format!("{backup}:f")]),
            format!("my answer {round}")
        );
        assert_eq!(read(&ws, "f"), incoming);
        assert_eq!(git(&ws, &["status", "--porcelain"]), "");
        assert_eq!(git(&ws, &["stash", "list"]), "");
        assert!(moved["next"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["command"]
                .as_str()
                .is_some_and(|s| s.contains(backup))));
        previous.push(backup.to_owned());
    }
    assert_ne!(previous[0], previous[1]);
    assert_eq!(git(&ws, &["rev-parse", &format!("{}^1", previous[0])]), old);
    assert_eq!(
        git(&ws, &["show", &format!("{}:f", previous[0])]),
        "my answer first"
    );
}

#[test]
fn unsaved_work_stops_the_rebase_and_nothing_moves() {
    let fx = repo();
    let (id, ws, head) = saved(&fx, "work", "work\n");
    upstream(&fx, "up", "up\n");
    std::fs::write(ws.join("loose"), "loose\n").unwrap();
    let refused = change(&fx.path, &["rebase", &id], 2);
    assert_eq!(refused["error"]["code"], "uncommitted-work", "{refused}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn an_ignored_file_in_the_way_stops_the_rebase() {
    let fx = repo();
    let (id, ws, head) = saved(&fx, "work", "work\n");
    upstream(&fx, "up", "up\n");
    std::fs::write(fx.path.join(".git/info/exclude"), "up\n").unwrap();
    std::fs::write(ws.join("up"), "mine\n").unwrap();
    let refused = change(&fx.path, &["rebase", &id], 2);
    assert_eq!(refused["error"]["code"], "ignored-in-the-way", "{refused}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn rebase_follows_the_saved_head_below_but_a_branch_override_still_checks_the_stack() {
    let fx = repo();
    let (below, ws, head_below) = saved(&fx, "below", "below\n");
    let started = change(
        &fx.path,
        &["start", "--name", "above", "--base", &head_below],
        0,
    );
    let above = started["change"]["id"].as_str().unwrap();
    let upper_ws = PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    commit(&upper_ws, "above", "above\n", "Above");
    change(&upper_ws, &["save", above], 0);
    upstream(&fx, "up", "up\n");
    let refused = change(&fx.path, &["rebase", above, "--onto", "main"], 2);
    assert_eq!(refused["error"]["code"], "base-not-landed", "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains(&below),
        "{refused}"
    );

    let newer = commit(&ws, "extra", "extra\n", "More below");
    change(&ws, &["save", &below], 0);
    let plan = change(&fx.path, &["rebase", above, "--dry-run"], 0);
    assert_eq!(plan["onto_tip"], newer, "{plan}");
    assert_eq!(
        plan["next"][0]["command"],
        format!("stw change rebase {above}"),
        "{plan}"
    );
    let done = change(&fx.path, &["rebase", above], 0);
    assert_eq!(done["onto"], format!("change:{below}"), "{done}");
    assert_eq!(git(&upper_ws, &["rev-parse", "HEAD~1"]), newer);
    assert_eq!(read(&upper_ws, "extra"), "extra\n");
    assert!(!upper_ws.join("up").exists());
    change(&fx.path, &["land", above], 2);
}

#[test]
fn a_rewritten_predecessor_supplies_its_new_head_and_later_its_landing_branch() {
    let fx = repo();
    let (lower, ws, head) = saved(&fx, "lower", "first\n");
    let started = change(&fx.path, &["start", "--name", "above", "--base", &head], 0);
    let above = started["change"]["id"].as_str().unwrap();
    let upper_ws = PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    commit(&upper_ws, "above", "above\n", "Above");
    change(&upper_ws, &["save", above], 0);
    std::fs::write(ws.join("lower"), "corrected\n").unwrap();
    git(&ws, &["commit", "-qa", "--amend", "--no-edit"]);
    change(&ws, &["save", &lower], 0);
    let corrected = git(&ws, &["rev-parse", "HEAD"]);
    let done = change(&fx.path, &["rebase", above], 0);
    assert_eq!(done["onto_tip"], corrected, "{done}");
    assert_eq!(read(&upper_ws, "lower"), "corrected\n");

    git(&fx.path, &["branch", "release"]);
    retarget(&fx.path, &lower, "release");
    change(&fx.path, &["land", &lower, "--into", "release"], 0);
    git(&fx.path, &["checkout", "-q", "release"]);
    let release = upstream(&fx, "later", "later\n");
    let done = change(&fx.path, &["rebase", above], 0);
    assert_eq!(done["onto"], "refs/heads/release", "{done}");
    assert_eq!(git(&upper_ws, &["rev-parse", "HEAD~1"]), release);
}

#[test]
fn the_branch_it_follows_wins_even_with_two_default_branches() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "work", "work\n");
    git(&fx.path, &["checkout", "-qb", "release"]);
    let release = upstream(&fx, "release", "release\n");
    super::change_follows::legacy_link(&fx, &id, "refs/heads/release");
    git(&fx.path, &["checkout", "-q", "main"]);
    git(&fx.path, &["branch", "master"]);
    let main = upstream(&fx, "main_file", "main\n");
    let done = change(&fx.path, &["rebase", &id], 0);
    assert_eq!(done["onto"], "refs/heads/release");
    assert_eq!(git(&ws, &["rev-parse", "HEAD~1"]), release);
    let explicit = change(&fx.path, &["rebase", &id, "--onto", "main"], 2);
    assert_eq!(explicit["error"]["code"], "base-not-landed", "{explicit}");
    assert_ne!(git(&ws, &["rev-parse", "HEAD~1"]), main);
    git(&fx.path, &["branch", "-D", "release"]);
    let missing = change(&fx.path, &["rebase", &id], 2);
    assert_eq!(missing["error"]["code"], "missing-branch", "{missing}");
}

/// The part below landed as other commits: only the saved commits are replayed, not those of the part below.
#[test]
fn a_base_that_landed_as_other_commits_counts_as_landed() {
    let fx = repo();
    let (_below, _ws, head_below) = saved(&fx, "below", "below\n");
    let started = change(
        &fx.path,
        &["start", "--name", "above", "--base", &head_below],
        0,
    );
    let above = started["change"]["id"].as_str().unwrap().to_string();
    let ws = PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    commit(&ws, "above", "above\n", "Above");
    change(&ws, &["save", &above], 0);
    upstream(&fx, "up", "up\n");
    let landed = upstream(&fx, "below", "below\n");
    let done = change(&fx.path, &["rebase", &above, "--onto", "main"], 0);
    assert_eq!(done["commits"].as_array().unwrap().len(), 1, "{done}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD~1"]), landed);
}

#[test]
fn sync_is_the_next_step_when_the_landing_is_already_upstream() {
    let fx = repo();
    let (lower, ws, head) = saved(&fx, "lower", "first\n");
    let started = change(&fx.path, &["start", "--name", "above", "--base", &head], 0);
    let above = started["change"]["id"].as_str().unwrap();
    let upper_ws = PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    commit(&upper_ws, "above", "above\n", "Above");
    change(&upper_ws, &["save", above], 0);

    upstream(&fx, "before", "before\n");
    let main = git(&fx.path, &["rev-parse", "main"]);
    std::fs::write(ws.join("lower"), "corrected\n").unwrap();
    git(&ws, &["commit", "-qa", "--amend", "--no-edit"]);
    change(&ws, &["save", &lower], 0);
    change(&fx.path, &["land", &lower], 0);
    git(
        &fx.path,
        &["update-ref", "refs/remotes/origin/main", "main"],
    );
    git(&fx.path, &["reset", "--hard", &main]);
    let landing = git(&fx.path, &["rev-parse", "origin/main"]);
    let unrelated = git(
        &fx.path,
        &["commit-tree", "main^{tree}", "-p", &main, "-m", "Unrelated"],
    );
    git(
        &fx.path,
        &["update-ref", "refs/remotes/origin/main", &unrelated],
    );
    let missing = change(&fx.path, &["rebase", above, "--onto", "main"], 2);
    assert_eq!(
        missing["error"]["next"],
        format!("stw change reopen {lower}"),
        "{missing}"
    );
    git(
        &fx.path,
        &["update-ref", "refs/remotes/origin/main", &landing],
    );
    let refused = change(&fx.path, &["rebase", above, "--onto", "main"], 2);
    assert_eq!(refused["next"][0]["command"], "stw sync", "{refused}");

    upstream(&fx, "other", "other\n");
    let diverged = change(&fx.path, &["rebase", above, "--onto", "main"], 2);
    assert_eq!(
        diverged["next"][0]["command"],
        format!("stw change reopen {lower}"),
        "{diverged}"
    );
}

#[test]
fn work_that_the_target_has_is_left_where_it_is() {
    let fx = repo();
    let (id, ws, head) = saved(&fx, "work", "work\n");
    upstream(&fx, "work", "work\n");
    let done = change(&fx.path, &["rebase", &id], 0);
    assert_eq!(done["disposition"], "already-integrated", "{done}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_recorded_default_branch_still_wins_with_a_second_default() {
    let fx = repo();
    let (id, _ws, _) = saved(&fx, "work", "work\n");
    upstream(&fx, "up", "up\n");
    git(&fx.path, &["branch", "master"]);
    let done = change(&fx.path, &["rebase", &id], 0);
    assert_eq!(done["onto"], "refs/heads/main", "{done}");
}

fn run_in(ws: &std::path::Path, args: &[&str], kill: Option<&str>) -> std::process::Output {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_stw"));
    command
        .current_dir(ws)
        .envs((args.get(1) == Some(&"rebase")).then_some(("STW_ACTOR", "script")))
        .args(args)
        .stdin(std::process::Stdio::null());
    if let Some(step) = kill {
        command.env("STW_UNDO_KILL_AT", step);
    }
    command.output().unwrap()
}

fn undo(ws: &std::path::Path, command: &str) {
    let out = run_in(ws, &[command], None);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
}

/// `stw undo` returns the stand before the rebase, `redo` the conflict: as a copy of the commit, which still counts.
fn undo_and_redo(file: &str, mine: &str, upstream_content: Option<&str>) {
    let fx = repo();
    let (id, ws, head) = saved(&fx, file, mine);
    match upstream_content {
        Some(content) => drop(upstream(&fx, file, content)),
        None => {
            git(&fx.path, &["rm", "-q", file]);
            git(&fx.path, &["commit", "-qm", "Upstream"]);
        }
    }
    let done = change(&fx.path, &["rebase", &id], 0);
    let conflicted = done["head"].as_str().unwrap().to_string();

    undo(&ws, "undo");
    let back = git(&ws, &["rev-parse", "HEAD"]);
    assert_eq!(
        git(&ws, &["rev-parse", "HEAD^{tree}"]),
        git(&ws, &["rev-parse", &format!("{head}^{{tree}}")])
    );
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(shown["data"]["change"]["head"], back.as_str(), "{shown}");
    assert_eq!(
        shown["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!([]),
        "{shown}"
    );

    undo(&ws, "redo");
    let again = git(&ws, &["rev-parse", "HEAD"]);
    assert_ne!(again, conflicted);
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!([file]),
        "{shown}"
    );
    let refused = change(&fx.path, &["land", &id, "--into", "main"], 2);
    assert_eq!(refused["error"]["code"], "conflicted", "{refused}");
    upstream(&fx, "more", "more\n");
    let refused = change(&fx.path, &["rebase", &id], 2);
    assert_eq!(refused["error"]["code"], "conflicted", "{refused}");
}

#[test]
fn a_binary_conflict_still_blocks_after_undo_and_redo() {
    undo_and_redo("b", "\0mine", Some("\0upstream"));
}

#[test]
fn a_change_against_a_deletion_still_blocks_after_undo_and_redo() {
    undo_and_redo("f", "one\nmine\n", None);
}

#[test]
fn a_rebase_that_was_stopped_can_still_be_taken_back() {
    for step in ["rebase-before-reset", "rebase-after-reset"] {
        let fx = repo();
        let (id, ws, head) = saved(&fx, "f", &FILE.replace("two", "mine"));
        upstream(&fx, "f", &FILE.replace("two", "upstream"));
        let out = run_in(&fx.path, &["change", "rebase", &id], Some(step));
        assert!(!out.status.success(), "{step}: {out:?}");
        if step == "rebase-before-reset" {
            // nothing moved: the same command makes it
            assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
            change(&fx.path, &["rebase", &id], 0);
        } else {
            // the worktree moved: undo names the save, which records it with the new base
            let out = run_in(&ws, &["undo"], None);
            assert!(
                text(&out).contains(&format!("stw change save {id}")),
                "{out:?}"
            );
            change(&ws, &["save", &id], 0);
        }
        let shown = change(&fx.path, &["show", &id], 0);
        assert_eq!(
            shown["data"]["change"]["conflicts"]["value"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| file["path"].clone())
                .collect::<Value>(),
            serde_json::json!(["f"]),
            "{step}: {shown}"
        );
        assert_eq!(
            shown["data"]["change"]["base"],
            git(&fx.path, &["rev-parse", "main"]),
            "{step}: {shown}"
        );
        undo(&ws, "undo");
        assert_eq!(read(&ws, "f"), FILE.replace("two", "mine"), "{step}");
        undo(&ws, "redo");
        assert!(read(&ws, "f").contains("STW conflict"), "{step}");
    }
}

/// The ways a commit with a conflict stops being the commit that the record names.
#[derive(Clone, Copy, Debug)]
enum Rewrite {
    Amend,
    Absorb,
    Squash,
    Rebase,
}

fn rewrite(fx: &Fx, ws: &std::path::Path, how: Rewrite) {
    match how {
        Rewrite::Amend => {
            std::fs::write(ws.join("added"), "added\n").unwrap();
            git(ws, &["add", "-N", "."]);
            change(ws, &["commit", "--amend", "-m", "Amended"], 0);
        }
        Rewrite::Absorb => {
            std::fs::write(ws.join("note"), "one better\n").unwrap();
            git(ws, &["add", "-A"]);
            let plan = change(ws, &["absorb"], 0);
            let sum = plan["plan_sum"].as_str().unwrap().to_string();
            change(ws, &["absorb", "--apply", "--plan-sum", &sum], 0);
        }
        Rewrite::Squash => {
            std::fs::write(ws.join("added"), "added\n").unwrap();
            git(ws, &["add", "-A"]);
            let message = git(ws, &["log", "-1", "--format=%B"]);
            git(ws, &["reset", "-q", "--soft", "HEAD~1"]);
            git(ws, &["commit", "-qm", &message]);
        }
        Rewrite::Rebase => {
            upstream(fx, "later", "later\n");
            git(ws, &["rebase", "-q", "main"]);
        }
    }
}

/// A conflicted Change whose only commit also holds a file that the conflict does not touch.
fn conflicted(file: &str, mine: &str, theirs: Option<&str>) -> (Fx, String, PathBuf) {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    std::fs::write(ws.join("note"), "one\n").unwrap();
    commit(&ws, file, mine, "Work");
    change(&ws, &["save", &id], 0);
    match theirs {
        Some(content) => drop(upstream(&fx, file, content)),
        None => {
            git(&fx.path, &["rm", "-q", file]);
            git(&fx.path, &["commit", "-qm", "Upstream"]);
        }
    }
    change(&fx.path, &["rebase", &id], 0);
    (fx, id, ws)
}

fn land_refused(fx: &Fx, id: &str, context: &str) {
    let refused = change(&fx.path, &["land", id, "--into", "main"], 2);
    assert_eq!(
        refused["error"]["code"], "conflicted",
        "{context}: {refused}"
    );
}

/// A rewrite takes the conflict along, and only the return to the stand before the rebase leaves it.
#[test]
fn a_rewritten_conflict_commit_still_blocks_the_landing() {
    let text_mine = FILE.replace("two", "mine");
    let text_theirs = FILE.replace("two", "upstream");
    let cases: [(&str, &str, Option<&str>); 3] = [
        ("f", &text_mine, Some(&text_theirs)),
        ("b", "\0mine", Some("\0upstream")),
        ("f", &text_mine, None),
    ];
    for how in [
        Rewrite::Amend,
        Rewrite::Absorb,
        Rewrite::Squash,
        Rewrite::Rebase,
    ] {
        for (file, mine, theirs) in cases {
            let context = format!("{how:?} {file} {theirs:?}");
            let (fx, id, ws) = conflicted(file, mine, theirs);
            rewrite(&fx, &ws, how);
            // a person who takes the markers out by hand has not resolved it either
            if file == "f" && theirs.is_some() && matches!(how, Rewrite::Amend) {
                std::fs::write(ws.join("f"), "by hand\n").unwrap();
                git(&ws, &["add", "-N", "."]);
                change(&ws, &["commit", "--amend", "-m", "By hand"], 0);
            }
            change(&ws, &["save", &id], 0);
            let shown = change(&fx.path, &["show", &id], 0);
            assert_eq!(
                shown["data"]["change"]["conflicts"]["value"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|file| file["path"].clone())
                    .collect::<Value>(),
                serde_json::json!([file]),
                "{context}: {shown}"
            );
            land_refused(&fx, &id, &context);
        }
    }
}

#[test]
fn undo_leaves_a_rewritten_conflict_and_redo_brings_it_back() {
    let (fx, id, ws) = conflicted("b", "\0mine", Some("\0upstream"));
    rewrite(&fx, &ws, Rewrite::Amend);
    change(&ws, &["save", &id], 0);
    undo(&ws, "undo");
    undo(&ws, "undo");
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!([]),
        "{shown}"
    );
    assert_eq!(std::fs::read(ws.join("b")).unwrap(), b"\0mine");
    undo(&ws, "redo");
    land_refused(&fx, &id, "redo");
}

#[test]
fn work_done_between_a_stopped_rebase_and_the_save_keeps_the_conflict() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "b", "\0mine");
    upstream(&fx, "b", "\0upstream");
    let out = run_in(
        &fx.path,
        &["change", "rebase", &id],
        Some("rebase-after-reset"),
    );
    assert!(!out.status.success(), "{out:?}");
    std::fs::write(ws.join("added"), "added\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-q", "--amend", "--no-edit"]);
    change(&ws, &["save", &id], 0);
    land_refused(&fx, &id, "stopped");
}

#[test]
fn a_change_started_on_a_conflict_keeps_it_when_it_squashes_the_commit_away() {
    let (fx, _id, ws) = conflicted("b", "\0mine", Some("\0upstream"));
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let started = change(&fx.path, &["start", "--name", "above", "--base", &head], 0);
    let above = started["change"]["id"].as_str().unwrap().to_string();
    let top = PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    commit(&top, "above", "above\n", "Above");
    change(&top, &["save", &above], 0);
    git(&top, &["reset", "-q", "--soft", "main"]);
    git(&top, &["commit", "-qm", &format!("All\n\nStw-Id: {above}")]);
    change(
        &top,
        &[
            "save",
            &above,
            "--base",
            &git(&fx.path, &["rev-parse", "main"]),
        ],
        0,
    );
    land_refused(&fx, &above, "stacked");
    upstream(&fx, "other", "later\n");
    git(&top, &["rebase", "main"]);
    let main = git(&fx.path, &["rev-parse", "main"]);
    change(&top, &["save", &above, "--base", &main], 0);
    land_refused(&fx, &above, "manual rebase of the squash");
}

#[test]
fn a_change_on_a_conflict_lists_it_with_the_change_that_made_it() {
    let (fx, id, ws) = conflicted("b", "\0mine", Some("\0upstream"));
    let head = git(&ws, &["rev-parse", "HEAD"]);
    let started = change(&fx.path, &["start", "--name", "above", "--base", &head], 0);
    let above = started["change"]["id"].as_str().unwrap().to_string();
    let shown = change(&fx.path, &["show", &above], 0);
    assert_eq!(
        shown["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!([format!("b (from {id})")]),
        "{shown}"
    );
}

#[test]
fn an_open_conflict_refuses_the_closing_of_work_that_the_target_already_has() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    std::fs::write(ws.join("k"), "k\n").unwrap();
    commit(&ws, "b", "\0mine", "Work");
    change(&ws, &["save", &id], 0);
    upstream(&fx, "b", "\0upstream");
    change(&fx.path, &["rebase", &id], 0);
    // the commit of the Change on main as another commit, as a merge by hand or by another tool leaves it
    // (after a further commit: else the copy can be the commit itself)
    upstream(&fx, "other", "other\n");
    git(
        &fx.path,
        &["cherry-pick", &git(&ws, &["rev-parse", "HEAD"])],
    );
    land_refused(&fx, &id, "the work is there but for the conflict");
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!(["b"])
    );
    let reconciled = change(&fx.path, &["reconcile", &id, "--into", "main"], 0);
    let text = reconciled.to_string();
    assert!(text.contains("conflicted"), "{text}");
    assert_eq!(
        change(&fx.path, &["show", &id], 0)["data"]["change"]["status"],
        "open"
    );
    let abandoned = change(&fx.path, &["abandon", &id], 0);
    assert_eq!(
        abandoned["data"]["items"][0]["changes"][0]["conflicts"],
        serde_json::json!(["b"]),
        "{abandoned}"
    );
}

/// The new base renamed the file that the Change edited: one row, one file with both versions.
#[test]
fn a_conflict_in_a_renamed_file_is_kept_under_the_new_name() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    git(&fx.path, &["mv", "f", "g"]);
    upstream(&fx, "g", &FILE.replace("two", "upstream"));
    let shown = text(&stw(&fx.path, &["rebase", &id]));
    assert!(shown.contains("rebased, 1 conflict onto main"), "{shown}");
    assert!(
        shown.contains("g (was f): both versions are in marker blocks"),
        "{shown}"
    );
    assert!(read(&ws, "g").contains("mine"));
    let doc = change(&fx.path, &["show", &id], 0);
    assert_eq!(
        doc["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!(["g (was f)"]),
        "{doc}"
    );
    land_refused(&fx, &id, "renamed");
}

/// A version that is in no file stays in the repository, and the command that shows it is printed.
#[test]
fn a_version_in_no_file_survives_a_gc() {
    let fx = repo();
    let own = FILE.replace("two", "mine");
    let (id, ws) = start(&fx.path);
    git(&ws, &["mv", "f", "g"]);
    commit(&ws, "g", &own, "Work");
    change(&ws, &["save", &id], 0);
    git(&fx.path, &["rm", "-q", "f"]);
    git(&fx.path, &["commit", "-qm", "Upstream"]);
    let shown = text(&stw(&fx.path, &["rebase", &id]));
    let command = shown
        .lines()
        .find_map(|line| line.split_once("NOT in the worktree: git show "))
        .map(|(_, oid)| oid.trim().to_string())
        .unwrap_or_else(|| panic!("{shown}"));
    git(&ws, &["reflog", "expire", "--expire=now", "--all"]);
    git(&fx.path, &["gc", "-q", "--prune=now"]);
    assert_eq!(git(&fx.path, &["show", &command]), own.trim_end());
}

#[cfg(unix)]
#[test]
fn a_link_against_a_file_is_called_a_link() {
    let fx = repo();
    let (id, _ws, _) = saved(&fx, "f", "mine\n");
    std::fs::remove_file(fx.path.join("f")).unwrap();
    std::os::unix::fs::symlink("elsewhere", fx.path.join("f")).unwrap();
    git(&fx.path, &["commit", "-qam", "Upstream"]);
    let shown = text(&stw(&fx.path, &["rebase", &id]));
    assert!(
        shown.contains("f: a symbolic link on one side, a file on the other"),
        "{shown}"
    );
}

#[test]
fn a_conflicted_file_that_a_later_commit_renames_is_listed_once() {
    let fx = repo();
    let mine = FILE.replace("two", "mine");
    let (id, ws, _) = saved(&fx, "f", &mine);
    git(&ws, &["mv", "f", "g"]);
    git(&ws, &["commit", "-qm", &format!("Rename\n\nStw-Id: {id}")]);
    change(&ws, &["save", &id], 0);
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    let out = text(&stw(&fx.path, &["rebase", &id]));
    assert!(out.contains("rebased, 1 conflict onto main"), "{out}");
    let shown = change(&fx.path, &["show", &id], 0);
    assert_eq!(
        shown["data"]["change"]["conflicts"]["value"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].clone())
            .collect::<Value>(),
        serde_json::json!(["g (was f)"]),
        "{shown}"
    );
}

#[test]
fn a_row_names_the_path_where_the_file_of_the_target_is() {
    let fx = repo();
    let (id, ws) = start(&fx.path);
    std::fs::write(ws.join("kept"), "kept\n").unwrap();
    std::fs::write(ws.join("f"), FILE.replace("two", "mine")).unwrap();
    git(&ws, &["mv", "f", "fm"]);
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-qm", &format!("Rename\n\nStw-Id: {id}")]);
    git(&ws, &["rm", "-q", "fm"]);
    git(&ws, &["commit", "-qm", &format!("Delete\n\nStw-Id: {id}")]);
    change(&ws, &["save", &id], 0);
    git(&fx.path, &["mv", "f", "fu"]);
    let theirs = FILE.replace("two", "upstream");
    std::fs::write(fx.path.join("fu"), theirs).unwrap();
    git(&fx.path, &["commit", "-qam", "Upstream"]);
    let out = text(&stw(&fx.path, &["rebase", &id]));
    assert!(out.contains("The file of main is at fu"), "{out}");
}

fn on_top(fx: &Fx, base: &str, file: &str) -> (String, PathBuf, String) {
    let started = change(&fx.path, &["start", "--name", file, "--base", base], 0);
    let id = started["change"]["id"].as_str().unwrap().to_string();
    let ws = PathBuf::from(started["change"]["worktree"].as_str().unwrap());
    let tip = commit(&ws, file, "upper\n", file);
    change(&ws, &["save", &id], 0);
    (id, ws, tip)
}

#[test]
fn the_third_change_replaces_the_recorded_earlier_forms_of_both_changes_below() {
    let fx = repo();
    let (a, ws, a1) = saved(&fx, "first", "old\n");
    let (b, _, b1) = on_top(&fx, &a1, "second");
    let (c, top, _) = on_top(&fx, &b1, "third");
    std::fs::write(ws.join("first"), "fixed\n").unwrap();
    git(&ws, &["commit", "-qa", "--amend", "--no-edit"]);
    change(&ws, &["save", &a], 0);
    let middle = change(&fx.path, &["rebase", &b], 0);
    assert_eq!(middle["left_out"], serde_json::json!([a]), "{middle}");
    let upper = change(&fx.path, &["rebase", &c], 0);
    let mut replaced = vec![a, b];
    replaced.sort();
    assert_eq!(upper["left_out"], serde_json::json!(replaced), "{upper}");
    assert_eq!(
        git(&top, &["rev-parse", "HEAD~1"]),
        middle["head"].as_str().unwrap()
    );
    assert_eq!(read(&top, "first"), "fixed\n");
    assert_eq!(read(&top, "third"), "upper\n");
}

#[test]
fn a_conflict_carried_in_the_base_does_not_strand_the_upper_change() {
    let fx = repo();
    let (lower, ws, first) = saved(&fx, "f", &FILE.replace("two", "mine"));
    let (upper, above, _) = on_top(&fx, &first, "above");
    upstream(&fx, "f", &FILE.replace("two", "theirs"));
    let bottom = change(&fx.path, &["rebase", &lower], 0);
    assert_eq!(bottom["conflicted"], true, "{bottom}");
    change(&fx.path, &["rebase", &upper], 0);
    change(&fx.path, &["resolve", &lower], 0);
    std::fs::write(ws.join("f"), FILE.replace("two", "both")).unwrap();
    let fixed = change(&fx.path, &["resolve", &lower, "--done"], 0);
    let done = change(&fx.path, &["rebase", &upper], 0);
    assert_eq!(
        done["onto_tip"], fixed["data"]["items"][0]["changes"][0]["after"],
        "{done}"
    );
    assert_eq!(read(&above, "f"), FILE.replace("two", "both"));
    assert_eq!(read(&above, "above"), "upper\n");
}

#[test]
fn a_follows_link_never_drops_an_unrelated_change_or_a_trailer_alone() {
    for trailer_only in [false, true] {
        let fx = repo();
        let (below, _, _) = saved(&fx, "below", "below\n");
        let (other, _, head) = saved(&fx, "other", "other\n");
        let base = if trailer_only {
            commit(
                &fx.path,
                "forged",
                "forged\n",
                &format!("Forged\n\nStw-Id: {below}"),
            )
        } else {
            head
        };
        let (top, ws, before) = on_top(&fx, &base, "above");
        super::change_follows::legacy_link(&fx, &top, &format!("change:{below}"));
        let refused = change(&fx.path, &["rebase", &top], 2);
        assert_eq!(refused["error"]["code"], "base-not-landed", "{refused}");
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(
            message.contains(if trailer_only { &below } else { &other }),
            "{message}"
        );
        assert!(!message.contains("--into"), "{message}");
        assert_eq!(
            refused["error"]["next"],
            format!("stw change show {top}"),
            "{refused}"
        );
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), before);
    }
}

#[test]
fn an_abandoned_predecessor_cannot_be_a_default_target() {
    let fx = repo();
    let (below, _, head) = saved(&fx, "below", "below\n");
    let (above, ws, old) = on_top(&fx, &head, "above");
    change(&fx.path, &["abandon", &below], 0);
    upstream(&fx, "later", "later\n");
    let refused = change(&fx.path, &["rebase", &above], 2);
    assert_eq!(
        refused["error"]["next"],
        format!("stw change reopen {below}"),
        "{refused}"
    );
    assert!(refused["error"]["message"]
        .as_str()
        .unwrap()
        .contains("was abandoned. Reopen"));
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), old);
}

#[test]
fn rebase_rechecks_the_target_and_the_follows_record_under_the_lock() {
    use super::change::{fake_git_wrapping, json_with_path, real_git};
    for changed_record in [true, false] {
        let fx = repo();
        let (id, ws, old) = saved(&fx, "work", "work\n");
        let ahead = upstream(&fx, "new", "new\n");
        git(&fx.path, &["branch", "release", "main~1"]);
        let (reference, value) = if changed_record {
            let reference = format!("refs/stw/changes/{id}/meta");
            super::change_follows::legacy_link(&fx, &id, "refs/heads/release");
            let meta = git(&fx.path, &["rev-parse", &reference]);
            super::change_follows::legacy_link(&fx, &id, "refs/heads/main");
            (reference, meta)
        } else {
            (
                "refs/heads/main".to_string(),
                git(&fx.path, &["rev-parse", "release"]),
            )
        };
        let bin = crate::common::tempdir();
        let path = fake_git_wrapping(
            bin.path(),
            "ls-files",
            "",
            &format!(
                "'{}' update-ref {reference} {value} >&2",
                real_git().display()
            ),
        );
        let refused = json_with_path(&fx.path, &["rebase", &id], &path, 2);
        assert_eq!(refused["error"]["code"], "target-moved", "{refused}");
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), old);
        assert_eq!(git(&fx.path, &["rev-parse", &reference]), value);
        assert_ne!(value, ahead);
    }
}

#[test]
fn the_upper_change_leaves_the_conflict_when_its_base_is_replaced_after_resolution() {
    for amend in [true, false] {
        let (fx, lower, ws) = conflicted(
            "f",
            &FILE.replace("two", "mine"),
            Some(&FILE.replace("two", "upstream")),
        );
        let conflict = git(&ws, &["rev-parse", "HEAD"]);
        let (upper, above, _) = on_top(&fx, &conflict, "above");
        let paths = || {
            change(&fx.path, &["show", &upper], 0)["data"]["change"]["conflicts"]["value"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| file["path"].clone())
                .collect::<Value>()
        };
        assert_eq!(paths(), serde_json::json!([format!("f (from {lower})")]));
        change(&fx.path, &["resolve", &lower], 0);
        std::fs::write(ws.join("f"), FILE.replace("two", "both")).unwrap();
        change(&fx.path, &["resolve", &lower, "--done"], 0);
        if amend {
            std::fs::write(ws.join("extra"), "more\n").unwrap();
            git(&ws, &["add", "extra"]);
            git(&ws, &["commit", "-q", "--amend", "--no-edit"]);
            change(&ws, &["save", &lower], 0);
        } else {
            upstream(&fx, "later", "later\n");
            change(&fx.path, &["rebase", &lower], 0);
        }
        // Until the upper Change actually moves, it still holds the old form.
        assert_eq!(paths(), serde_json::json!([format!("f (from {lower})")]));
        change(&fx.path, &["rebase", &upper], 0);
        assert_eq!(read(&above, "f"), FILE.replace("two", "both"));
        assert_eq!(paths(), serde_json::json!([]));
        change(&fx.path, &["land", &lower], 0);
        change(&fx.path, &["land", &upper], 0);
        assert_eq!(read(&fx.path, "above"), "upper\n");
    }
}

/// Inherit the conflict either at start, or when rebase first moves
/// the upper Change onto the lower head. Then put it into one own commit.
fn squash_inherited(binary: bool, at_start: bool) -> (Fx, String, String, PathBuf) {
    let fx = repo();
    let (path, mine, theirs) = if binary {
        ("b", "\0mine".to_string(), "\0theirs".to_string())
    } else {
        (
            "f",
            FILE.replace("two", "mine"),
            FILE.replace("two", "theirs"),
        )
    };
    let (lower, _, head) = saved(&fx, path, &mine);
    let mut existing = (!at_start).then(|| on_top(&fx, &head, "above"));
    upstream(&fx, path, &theirs);
    let conflict = change(&fx.path, &["rebase", &lower], 0);
    assert_eq!(conflict["conflicted"], true, "{conflict}");
    let (upper, above, _) = if let Some(top) = existing.take() {
        change(&fx.path, &["rebase", &top.0], 0);
        top
    } else {
        on_top(&fx, conflict["head"].as_str().unwrap(), "above")
    };
    let check = || {
        let doc = change(&fx.path, &["show", &upper], 0);
        assert_eq!(
            doc["data"]["change"]["conflicts"]["value"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| file["path"].clone())
                .collect::<Value>(),
            serde_json::json!([format!("{path} (from {lower})")]),
            "{doc}"
        );
    };
    check();
    git(&above, &["reset", "--soft", "main"]);
    git(
        &above,
        &["commit", "-qm", &format!("All\n\nStw-Id: {upper}")],
    );
    let base = git(&fx.path, &["rev-parse", "main"]);
    change(&above, &["save", &upper, "--base", &base], 0);
    check();
    (fx, lower, upper, above)
}

#[test]
fn a_squashed_conflict_is_in_the_replay_even_when_the_change_below_made_it() {
    for at_start in [true, false] {
        let (fx, lower, upper, above) = squash_inherited(false, at_start);
        let before = git(&above, &["rev-parse", "HEAD"]);
        let marked = read(&above, "f");
        upstream(&fx, "f", &FILE.replace("two", "later"));
        for dry in [true, false] {
            let mut args = vec!["rebase", &upper, "--onto", "main"];
            if dry {
                args.push("--dry-run");
            }
            let refused = change(&fx.path, &args, 2);
            assert_eq!(refused["error"]["code"], "conflicted", "{refused}");
            assert_eq!(
                refused["error"]["next"],
                format!("stw change resolve {lower}"),
                "{refused}"
            );
            assert_eq!(git(&above, &["rev-parse", "HEAD"]), before);
            assert_eq!(read(&above, "f"), marked);
        }
    }
}

#[test]
fn the_squash_needs_undo_when_the_change_below_already_resolved_its_conflict() {
    let (fx, lower, upper, above) = squash_inherited(false, true);
    let worktree = fx.path.join(".worktrees").join(&lower);
    change(&fx.path, &["resolve", &lower], 0);
    std::fs::write(worktree.join("f"), FILE.replace("two", "both")).unwrap();
    change(&fx.path, &["resolve", &lower, "--done"], 0);
    upstream(&fx, "f", &FILE.replace("two", "later"));
    let before = git(&above, &["rev-parse", "HEAD"]);
    let refused = change(&fx.path, &["rebase", &upper, "--onto", "main"], 2);
    assert_eq!(refused["error"]["code"], "conflicted", "{refused}");
    assert_eq!(refused["error"]["next"], "stw undo", "{refused}");
    let reason = refused["error"]["message"].as_str().unwrap();
    assert!(
        reason.contains(&format!("stw change rebase {upper}")),
        "{refused}"
    );
    assert!(reason.contains(&lower), "{refused}");
    assert!(reason.contains(&upper), "{refused}");
    assert_eq!(git(&above, &["rev-parse", "HEAD"]), before);
    undo(&above, "undo");
    let retried = change(&above, &["rebase", &upper], 0);
    assert_eq!(retried["conflicted"], false, "{retried}");
}

#[test]
fn a_squashed_binary_conflict_keeps_the_target_in_place_in_both_orders() {
    for at_start in [true, false] {
        let (fx, _, upper, _) = squash_inherited(true, at_start);
        let before = git(&fx.path, &["rev-parse", "main"]);
        land_refused(&fx, &upper, "binary from the Change below");
        assert_eq!(git(&fx.path, &["rev-parse", "main"]), before);
    }
}

#[test]
fn the_middle_change_must_first_carry_the_latest_lower_head() {
    let fx = repo();
    let (a, ws, first) = saved(&fx, "first", "old\n");
    let (b, _, second) = on_top(&fx, &first, "second");
    let (c, top, head) = on_top(&fx, &second, "third");
    let amend = |what: &str| {
        std::fs::write(ws.join("first"), what).unwrap();
        git(&ws, &["commit", "-qa", "--amend", "--no-edit"]);
        change(&ws, &["save", &a], 0);
    };
    amend("fixed\n");
    change(&fx.path, &["rebase", &b], 0);
    amend("latest\n");
    let refused = change(&fx.path, &["rebase", &c], 2);
    assert_eq!(refused["error"]["code"], "base-not-landed", "{refused}");
    assert_eq!(
        refused["error"]["next"],
        format!("stw change rebase {b}"),
        "{refused}"
    );
    assert!(
        refused["error"]["message"].as_str().unwrap().contains(&a),
        "{refused}"
    );
    assert_eq!(git(&top, &["rev-parse", "HEAD"]), head);
    change(&fx.path, &["rebase", &b], 0);
    change(&fx.path, &["rebase", &c], 0);
    assert_eq!(read(&top, "first"), "latest\n");
}

#[test]
fn the_uppermost_change_points_to_the_first_missing_rebase_in_a_longer_stack() {
    let fx = repo();
    let (a, ws, first) = saved(&fx, "first", "old\n");
    let (b, _, second) = on_top(&fx, &first, "second");
    let (c, top, head) = on_top(&fx, &second, "third");
    let (d, last, last_head) = on_top(&fx, &head, "fourth");
    let amend = |what: &str| {
        std::fs::write(ws.join("first"), what).unwrap();
        git(&ws, &["commit", "-qa", "--amend", "--no-edit"]);
        change(&ws, &["save", &a], 0);
    };
    amend("fixed\n");
    change(&fx.path, &["rebase", &b], 0);
    change(&fx.path, &["rebase", &c], 0);
    let middle_head = git(&top, &["rev-parse", "HEAD"]);
    amend("latest\n");
    let refuse = |id: &str, first: &str, missing: &str| {
        let refused = change(&fx.path, &["rebase", id], 2);
        assert_eq!(refused["error"]["code"], "base-not-landed", "{refused}");
        assert_eq!(
            refused["error"]["next"],
            format!("stw change rebase {first}"),
            "{refused}"
        );
        assert!(
            refused["error"]["message"]
                .as_str()
                .unwrap()
                .contains(missing),
            "{refused}"
        );
        assert_eq!(git(&last, &["rev-parse", "HEAD"]), last_head);
    };
    refuse(&d, &b, &a);
    assert_eq!(git(&top, &["rev-parse", "HEAD"]), middle_head);
    change(&fx.path, &["rebase", &b], 0);
    refuse(&d, &c, &b);
    change(&fx.path, &["rebase", &c], 0);
    change(&fx.path, &["rebase", &d], 0);
    assert_eq!(read(&last, "first"), "latest\n");
}

#[test]
fn rebase_autostash_overlapping_staged_edits_stay_pinned_through_undo() {
    let fx = repo();
    let (id, ws, original) = saved(&fx, "work", "saved\n");
    upstream(&fx, "f", "their change\n");
    std::fs::write(ws.join("f"), "my staged change\n").unwrap();
    git(&ws, &["add", "f"]);
    std::fs::write(ws.join("f"), "my unstaged change\n").unwrap();
    let moved = change(&fx.path, &["rebase", &id, "--autostash"], 0);
    let pin = moved["autostash"][0]["kept"]
        .as_str()
        .unwrap_or_else(|| panic!("{moved}"));
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    assert_eq!(read(&ws, "f"), "their change\n");
    undo(&ws, "undo");
    assert_eq!(git(&ws, &["rev-parse", &format!("{pin}^1")]), original);
    assert_eq!(
        git(&ws, &["show", &format!("{pin}^2:f")]),
        "my staged change"
    );
    assert_eq!(
        git(&ws, &["show", &format!("{pin}:f")]),
        "my unstaged change"
    );
    assert_eq!(read(&ws, "f"), FILE);
}

#[test]
fn rebase_autostash_preview_refuses_untracked_subtree_and_parent_before_replay() {
    for (incoming, loose) in [("incoming", "incoming/note"), ("incoming/note", "incoming")] {
        let fx = repo();
        let (id, ws, head) = saved(&fx, "work", "saved\n");
        std::fs::create_dir_all(fx.path.join(incoming).parent().unwrap()).unwrap();
        upstream(&fx, incoming, "upstream\n");
        std::fs::create_dir_all(ws.join(loose).parent().unwrap()).unwrap();
        std::fs::write(ws.join(loose), "local\n").unwrap();
        let before = tree_snapshot(&fx.path);
        let refused = change(&fx.path, &["rebase", &id, "--autostash", "--dry-run"], 2);
        assert_eq!(
            refused["error"]["code"], "untracked-in-the-way",
            "{refused}"
        );
        assert_eq!(read(&ws, loose), "local\n");
        assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
        assert_eq!(tree_snapshot(&fx.path), before);
    }
}

#[test]
fn rebase_autostash_does_not_restore_head_over_a_loose_replacement_for_a_staged_deletion() {
    let fx = repo();
    let (id, ws, head) = saved(&fx, "work", "saved\n");
    git(&fx.path, &["rm", "f"]);
    git(&fx.path, &["commit", "-qm", "Delete on main"]);
    git(&ws, &["rm", "f"]);
    std::fs::write(ws.join("f"), "irreplaceable\n").unwrap();
    let original = git(&ws, &["status", "--porcelain"]);
    let refused = change(&fx.path, &["rebase", &id, "--autostash"], 2);
    assert_eq!(
        refused["error"]["code"], "untracked-in-the-way",
        "{refused}"
    );
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&ws, &["status", "--porcelain"]), original);
    assert_eq!(read(&ws, "f"), "irreplaceable\n");
    assert_eq!(git(&ws, &["for-each-ref", "refs/stw/autostash/"]), "");
}

#[test]
fn rebase_autostash_conflict_in_the_unstaged_layer_leaves_no_markers_or_partial_index() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "work", "saved\n");
    upstream(&fx, "f", "upstream\n");
    std::fs::write(ws.join("keep"), "index\n").unwrap();
    git(&ws, &["add", "keep"]);
    std::fs::write(ws.join("f"), "local\n").unwrap();
    let report = change(&fx.path, &["rebase", &id, "--autostash"], 0);
    assert_eq!(git(&ws, &["ls-files", "--unmerged"]), "");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    assert_eq!(read(&ws, "f"), "upstream\n");
    let pin = report["autostash"][0]["kept"].as_str().unwrap();
    assert_eq!(git(&ws, &["show", &format!("{pin}^2:keep")]), "index");
    assert_eq!(git(&ws, &["show", &format!("{pin}:f")]), "local");
}

#[test]
fn a_failed_reset_after_the_journal_is_a_failed_run() {
    let fx = repo();
    let (id, ws, head) = saved(&fx, "work", "work\n");
    upstream(&fx, "up", "up\n");
    let bin = tempfile::tempdir().unwrap();
    let path = super::change::fake_git(
        bin.path(),
        r#"case "$*" in *"reset --keep"*) exit 1;; esac"#,
    );
    let doc = super::change::json_with_path(&fx.path, &["rebase", &id], &path, 1);
    assert_eq!(doc["error"]["code"], "rebase-failed", "{doc}");
    assert_eq!(git(&ws, &["rev-parse", "HEAD"]), head);
}
