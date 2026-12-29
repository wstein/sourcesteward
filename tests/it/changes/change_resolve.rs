//! `stw change resolve`: the oldest open conflict is opened in the worktree of the Change, the edited files are taken
//! back, and what follows is computed again.
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

use super::change::{commit, gcommit, git, json as change, real, stw};
use super::change_rebase::{read, repo, saved, text, upstream, FILE};
use crate::common::Fx;

/// The work changes line two, the target changes it too; the Change is rebased.
fn conflicted() -> (Fx, String, PathBuf) {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    (fx, id, ws)
}

fn head(ws: &Path) -> String {
    git(ws, &["rev-parse", "HEAD"])
}

fn saved_head(fx: &Fx, id: &str) -> String {
    git(
        &fx.path,
        &["rev-parse", &format!("refs/stw/changes/{id}/head")],
    )
}

fn conflicts(fx: &Fx, id: &str) -> Value {
    change(&fx.path, &["show", id], 0)["data"]["change"]["conflicts"]["value"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].clone())
        .collect::<Value>()
}

/// Every marker block of `file` replaced by `with`.
pub(super) fn solve(ws: &Path, file: &str, with: &str) {
    let old = read(ws, file);
    let mut new = String::new();
    let mut inside = false;
    for line in old.split_inclusive('\n') {
        if line.starts_with("<<<<<<<") {
            inside = true;
            new.push_str(with);
        } else if line.starts_with(">>>>>>>") {
            inside = false;
        } else if !inside {
            new.push_str(line);
        }
    }
    std::fs::write(ws.join(file), new).unwrap();
}

fn refused(dir: &Path, args: &[&str], code: &str) -> String {
    let doc = change(dir, args, 2);
    assert_eq!(doc["error"]["code"], code, "{args:?}: {doc}");
    doc["error"]["message"].as_str().unwrap().to_string()
}

fn undo(ws: &Path, verb: &str) {
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(ws)
        .arg(verb)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{verb}: {out:?}");
}

#[test]
fn rerere_leaves_a_binary_conflict_for_explicit_confirmation() {
    let fx = repo();
    let mine = FILE.replace("two", "mine");
    let (a, first, _) = saved(&fx, "f", &mine);
    let (b, second) = super::change::start(&fx.path);
    std::fs::write(second.join("bin"), "\0mine").unwrap();
    commit(&second, "f", &mine, "Add binary");
    change(&second, &["save", &b], 0);
    std::fs::write(fx.path.join("bin"), "\0theirs").unwrap();
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &a], 0);
    change(&first, &["resolve", &a], 0);
    solve(&first, "f", "both\n");
    change(&first, &["resolve", &a, "--done"], 0);
    change(&fx.path, &["rebase", &b], 0);
    let open = change(&second, &["resolve", &b], 0);
    assert_eq!(
        open["data"]["items"][0]["changes"][0]["rerere_files"],
        serde_json::json!(["f"]),
        "{open}"
    );
    assert_eq!(read(&second, "f"), read(&first, "f"));
    assert!(refused(&second, &["resolve", &b, "--done"], "resolve-confirm").contains("bin"));
    let done = change(&second, &["resolve", &b, "--done", "bin"], 0);
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["next_conflict"],
        Value::Null,
        "{done}"
    );
}

#[test]
fn review_base_survives_resolving_a_conflict_with_an_open_request() {
    use super::local_review_autocarry::review;
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    // The conflict is below the tip: re-solving it also replays a later commit.
    commit(&ws, "extra", "saved later\n", "Follow-up");
    change(&fx.path, &["save", &id], 0);
    review(&fx.path, "terra-1", &["start", &id], 0);
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    let base = head(&fx.path);
    change(&fx.path, &["rebase", &id], 0);
    let conflicted_head = saved_head(&fx, &id);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "both\n");
    change(&fx.path, &["resolve", &id, "--done"], 0);
    let fixed = saved_head(&fx, &id);

    review(
        &fx.path,
        "sol-1",
        &["post", "--head", &fixed, "--vote", "Code-Review=+1"],
        0,
    );
    let shown = change(&fx.path, &["show", &id], 0);
    let item = &shown["data"]["change"];
    assert_eq!(item["base"], base);
    let versions = item["patch_sets"].as_array().unwrap();
    for tip in [conflicted_head, fixed] {
        let version = versions.iter().find(|row| row["head"] == tip).unwrap();
        assert_eq!(
            version["base"],
            serde_json::json!({"state":"ok","value":base})
        );
    }
}

#[test]
fn rerere_undo_of_the_reuse_opens_the_same_marker_for_manual_editing() {
    let (fx, id, ws) = conflicted();
    let first = change(&fx.path, &["resolve", &id], 0);
    assert_eq!(
        first["writes"],
        serde_json::json!(["worktree", "file"]),
        "{first}"
    );
    let again = change(&fx.path, &["resolve", &id], 0);
    assert_eq!(again["writes"], serde_json::json!([]), "{again}");
    assert_eq!(
        first["data"]["items"][0]["changes"][0]["rerere_files"],
        serde_json::json!([])
    );
    solve(&ws, "f", "both\n");
    let done = change(&fx.path, &["resolve", &id, "--done"], 0);
    assert_eq!(
        done["writes"],
        serde_json::json!(["local-ref", "worktree", "file"]),
        "{done}"
    );
    let base = git(&fx.path, &["rev-parse", "main^"]);
    let created = change(&fx.path, &["start", "--name", "second", "--base", &base], 0);
    let upper = created["change"]["id"].as_str().unwrap();
    let top = PathBuf::from(created["change"]["worktree"].as_str().unwrap());
    commit(&top, "f", &FILE.replace("two", "mine"), "Same conflict");
    change(&top, &["save", upper], 0);
    change(&fx.path, &["rebase", upper, "--onto", "main"], 0);
    let reused = change(&fx.path, &["resolve", upper], 0);
    assert_eq!(
        reused["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 1,
        "{reused}"
    );
    let op = reused["operation"].as_str().unwrap();
    assert_eq!(reused["next"][0]["command"], format!("stw undo {op}"));
    assert_eq!(
        reused["data"]["items"][0]["changes"][0]["rerere_files"],
        serde_json::json!(["f"])
    );
    let wrong = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .args(["undo", op, "--force", "--json"])
        .output()
        .unwrap();
    assert_eq!(wrong.status.code(), Some(2), "{wrong:?}");
    let refusal: Value = serde_json::from_slice(&wrong.stdout).unwrap();
    assert_eq!(refusal["error"]["code"], "foreign-operation", "{refusal}");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(
            reused["data"]["items"][0]["changes"][0]["undo_worktree"]
                .as_str()
                .unwrap(),
        )
        .args(["undo", op])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    for _ in 0..2 {
        let open = change(&top, &["resolve", upper], 0);
        assert_eq!(
            open["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 0,
            "{open}"
        );
        assert_eq!(
            open["data"]["items"][0]["changes"][0]["rerere_files"],
            serde_json::json!([])
        );
        assert!(read(&top, "f").contains("STW conflict"));
    }
    solve(&top, "f", "chosen again\n");
    change(&top, &["resolve", upper, "--done"], 0);
    assert_eq!(read(&top, "f"), FILE.replace("two", "chosen again"));
}

#[test]
fn rerere_lists_only_the_written_file_when_another_file_still_needs_an_answer() {
    let fx = repo();
    upstream(&fx, "g", "base\n");
    let (a, a_ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    let (b, b_ws) = super::change::start(&fx.path);
    std::fs::write(b_ws.join("g"), "other\n").unwrap();
    commit(&b_ws, "f", &FILE.replace("two", "mine"), "Both files");
    change(&b_ws, &["save", &b], 0);
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    upstream(&fx, "g", "new\n");
    change(&fx.path, &["rebase", &a], 0);
    change(&fx.path, &["resolve", &a], 0);
    solve(&a_ws, "f", "known\n");
    change(&fx.path, &["resolve", &a, "--done"], 0);
    change(&fx.path, &["rebase", &b], 0);
    let open = change(&fx.path, &["resolve", &b], 0);
    assert_eq!(
        open["data"]["items"][0]["changes"][0]["rerere_files"],
        serde_json::json!(["f"]),
        "{open}"
    );
    assert_eq!(
        open["data"]["items"][0]["changes"][0]["files"][0]["markers"], false,
        "{open}"
    );
    assert_eq!(
        open["data"]["items"][0]["changes"][0]["files"][1]["markers"], true,
        "{open}"
    );
    assert_eq!(read(&b_ws, "f"), FILE.replace("two", "known"));
    assert!(read(&b_ws, "g").contains("STW conflict"));
}

#[test]
fn rerere_restores_each_hunk_in_the_new_context_and_combines_separate_examples() {
    let fx = repo();
    let left = FILE.replace("two", "mine");
    let right = FILE.replace("six", "mine too");
    let (a, a_ws, _) = saved(&fx, "f", &left);
    let (b, b_ws, _) = saved(&fx, "f", &right);
    let (c, c_ws, _) = saved(&fx, "f", &left.replace("six", "mine too"));
    upstream(
        &fx,
        "f",
        &FILE
            .replace("two", "upstream")
            .replace("six", "also upstream"),
    );
    for (id, ws, answer) in [(&a, &a_ws, "lower\n"), (&b, &b_ws, "upper\n")] {
        change(&fx.path, &["rebase", id], 0);
        change(&fx.path, &["resolve", id], 0);
        solve(ws, "f", answer);
        change(&fx.path, &["resolve", id, "--done"], 0);
    }
    upstream(
        &fx,
        "f",
        &FILE
            .replace("two", "upstream")
            .replace("six", "also upstream")
            .replace("four", "new context"),
    );
    change(&fx.path, &["rebase", &c], 0);
    let out = stw(&fx.path, &["resolve", &c]);
    assert!(out.status.success(), "{out:?}");
    let shown = text(&out);
    assert!(shown.contains("resolved by rerere: 1"), "{shown}");
    assert!(shown.contains("  wrote: f"), "{shown}");
    assert!(shown.contains("undo: stw undo save-"), "{shown}");
    assert!(
        shown.contains(&format!(" in {}", c_ws.display())),
        "{shown}"
    );
    assert_eq!(
        read(&c_ws, "f"),
        FILE.replace("two", "lower")
            .replace("four", "new context")
            .replace("six", "upper")
    );
    assert_eq!(conflicts(&fx, &c), serde_json::json!([]));
}

#[test]
fn rerere_lets_a_person_finish_the_unmatched_gap_without_losing_context_or_the_first_answer() {
    let fx = repo();
    let (a, a_ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    let (b, b_ws, _) = saved(
        &fx,
        "f",
        &FILE.replace("two", "mine").replace("six", "different"),
    );
    let new = FILE
        .replace("two", "upstream")
        .replace("six", "later")
        .replace("four", "changed context");
    upstream(&fx, "f", &new);
    change(&fx.path, &["rebase", &a], 0);
    change(&fx.path, &["resolve", &a], 0);
    solve(&a_ws, "f", "known\n");
    change(&fx.path, &["resolve", &a, "--done"], 0);
    change(&fx.path, &["rebase", &b], 0);
    let at = head(&b_ws);
    let cache = fx.path.join(".git/rr-cache/existing");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("postimage"), "my answer\n").unwrap();
    for _ in 0..2 {
        let open = change(&fx.path, &["resolve", &b], 0);
        assert_eq!(
            open["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 1,
            "{open}"
        );
        assert_eq!(
            open["data"]["items"][0]["changes"][0]["rerere_files"],
            serde_json::json!(["f"])
        );
        assert_eq!(
            open["data"]["items"][0]["changes"][0]["files"][0]["markers"], true,
            "{open}"
        );
        let contents = read(&b_ws, "f");
        assert!(
            contents.starts_with("one\nknown\nthree\nchanged context\nfive\n"),
            "{contents}"
        );
        assert_eq!(
            contents.matches("<<<<<<< STW conflict").count(),
            1,
            "{contents}"
        );
        assert_eq!(head(&b_ws), at);
        assert_eq!(git(&b_ws, &["diff", "--cached", "--name-only"]), "");
    }
    refused(&fx.path, &["resolve", &b, "--done"], "resolve-open-blocks");
    solve(&b_ws, "f", "chosen by hand\n");
    let edited = change(&fx.path, &["resolve", &b], 0);
    assert_eq!(
        edited["data"]["items"][0]["changes"][0]["files"][0]["markers"], false,
        "{edited}"
    );
    let out = stw(&fx.path, &["resolve", &b]);
    assert!(!text(&out).contains("replace every marker"), "{out:?}");
    change(&fx.path, &["resolve", &b, "--done"], 0);
    assert_eq!(
        read(&b_ws, "f"),
        new.replace("upstream", "known")
            .replace("later", "chosen by hand")
    );
    assert_eq!(
        std::fs::read_to_string(cache.join("postimage")).unwrap(),
        "my answer\n"
    );
    assert_eq!(
        std::fs::read_dir(cache.parent().unwrap()).unwrap().count(),
        1
    );
    assert!(!fx.path.join(".git/MERGE_RR").exists());
    undo(&b_ws, "undo");
    let manual = change(&fx.path, &["resolve", &b], 0);
    assert_eq!(
        manual["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 0,
        "{manual}"
    );
    assert_eq!(read(&b_ws, "f").matches("<<<<<<< STW conflict").count(), 2);
}

#[test]
fn rerere_refusal_keeps_an_editable_open_resolve_and_explains_why() {
    let fx = repo();
    let (a, a_ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    let (b, b_ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &a], 0);
    change(&fx.path, &["resolve", &a], 0);
    solve(&a_ws, "f", "both\n");
    change(&fx.path, &["resolve", &a, "--done"], 0);
    change(&fx.path, &["rebase", &b], 0);
    let edited = read(&b_ws, "f").replace("one\n", "ONE\n");
    commit(&b_ws, "f", &edited, "Save later work on the same path");
    change(&b_ws, &["save", &b], 0);
    let report = change(&fx.path, &["resolve", &b], 0);
    assert_eq!(
        report["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 0,
        "{report}"
    );
    assert_eq!(
        report["data"]["items"][0]["changes"][0]["rerere_refusal"]["code"], "resolve-later-commit",
        "{report}"
    );
    assert!(read(&b_ws, "f").contains("STW conflict"));
    assert_eq!(
        change(&fx.path, &["resolve", &b], 0)["data"]["items"][0]["changes"][0]
            ["resolved_by_rerere"],
        0
    );
    change(&fx.path, &["resolve", &b, "--abort"], 0);
    assert_eq!(read(&b_ws, "f"), edited);
}

#[test]
fn rerere_retains_unicode_context_without_a_last_newline_and_a_later_commit() {
    let fx = repo();
    let (a, a_ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    let (b, b_ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    upstream(&fx, "f", &FILE.replace("two", "other"));
    change(&fx.path, &["rebase", &a], 0);
    change(&fx.path, &["resolve", &a], 0);
    solve(&a_ws, "f", "beide\n");
    change(&fx.path, &["resolve", &a, "--done"], 0);
    let next = FILE
        .replace("two", "other")
        .replace("seven\n", "Änderung unten");
    upstream(&fx, "f", &next);
    change(&fx.path, &["rebase", &b], 0);
    commit(&b_ws, "later", "saved later\n", "Keep my subject");
    change(&b_ws, &["save", &b], 0);
    let report = change(&fx.path, &["resolve", &b], 0);
    assert_eq!(
        report["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 1,
        "{report}"
    );
    assert_eq!(read(&b_ws, "f"), next.replace("other", "beide"));
    assert_eq!(read(&b_ws, "later"), "saved later\n");
    assert_eq!(git(&b_ws, &["log", "-1", "--format=%s"]), "Keep my subject");
    assert_eq!(git(&b_ws, &["status", "--porcelain"]), "");
}

#[test]
fn rerere_keeps_base_path_mode_and_side_order_part_of_the_key() {
    for different in ["path", "base", "mode", "reversed"] {
        let fx = repo();
        let other = if different == "path" { "other" } else { "f" };
        if different == "path" {
            upstream(&fx, other, FILE);
        }
        let (one, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
        let old = git(&fx.path, &["rev-parse", "HEAD"]);
        upstream(&fx, "f", &FILE.replace("two", "theirs"));
        change(&fx.path, &["rebase", &one], 0);
        change(&fx.path, &["resolve", &one], 0);
        solve(&ws, "f", "both\n");
        change(&fx.path, &["resolve", &one, "--done"], 0);
        git(&fx.path, &["switch", "-q", "-c", "later", &old]);
        git(&fx.path, &["config", "stw.durableBranches", "later"]);
        if different == "base" {
            upstream(&fx, other, &FILE.replace("two", "new base"));
        }
        let start = change(
            &fx.path,
            &["start", "--name", "alternative", "--base", "later"],
            0,
        );
        let id = start["change"]["id"].as_str().unwrap();
        let top = PathBuf::from(start["change"]["worktree"].as_str().unwrap());
        let (mine, theirs) = if different == "reversed" {
            ("theirs", "mine")
        } else {
            ("mine", "theirs")
        };
        commit(&top, other, &FILE.replace("two", mine), "Same sides");
        if different == "mode" {
            git(&top, &["update-index", "--chmod=+x", "--", other]);
            git(&top, &["commit", "-q", "--amend", "--no-edit"]);
            git(&top, &["restore", "--worktree", "--", other]);
        }
        change(&top, &["save", id], 0);
        upstream(&fx, other, &FILE.replace("two", theirs));
        change(&fx.path, &["rebase", id, "--onto", "later"], 0);
        let manual = change(&fx.path, &["resolve", id], 0);
        assert_eq!(
            manual["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 0,
            "{different}: {manual}"
        );
        assert!(read(&top, other).contains("STW conflict"), "{different}");
    }
}

#[test]
fn rerere_replays_a_live_solution_but_not_one_taken_back() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    let (probe, probe_ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    let (next, next_ws, tip) = saved(&fx, "f", &FILE.replace("two", "mine"));
    let upper = change(&fx.path, &["start", "--name", "upper", "--base", &tip], 0);
    let above = upper["change"]["id"].as_str().unwrap();
    let top = PathBuf::from(upper["change"]["worktree"].as_str().unwrap());
    commit(&top, "later", "saved\n", "Keep this");
    change(&top, &["save", above], 0);
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "wrong\n");
    change(&fx.path, &["resolve", &id, "--done"], 0);
    undo(&ws, "undo");
    change(&fx.path, &["rebase", &probe], 0);
    let shown = change(&fx.path, &["resolve", &probe], 0);
    assert_eq!(
        shown["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 0,
        "{shown}"
    );
    assert!(read(&probe_ws, "f").contains("STW conflict"));
    change(&fx.path, &["resolve", &probe, "--abort"], 0);
    change(&fx.path, &["resolve", &id], 0);
    assert!(read(&ws, "f").contains("STW conflict"));
    solve(&ws, "f", "both\n");
    change(&fx.path, &["resolve", &id, "--done"], 0);
    change(&fx.path, &["restack", above], 0);
    let done = change(&fx.path, &["resolve", &next], 0);
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 1,
        "{done}"
    );
    assert_eq!(read(&next_ws, "f"), FILE.replace("two", "both"));
    assert_eq!(conflicts(&fx, &next), serde_json::json!([]));
    assert_eq!(read(&top, "f"), FILE.replace("two", "both"));
    assert_eq!(read(&top, "later"), "saved\n");
    assert_eq!(git(&top, &["rev-parse", "HEAD^"]), head(&next_ws));
    assert!(!fx.path.join(".git/rr-cache").exists());
    assert!(!fx.path.join(".git/MERGE_RR").exists());
    undo(&fx.path, "undo");
    assert!(read(&next_ws, "f").contains("STW conflict"));
    undo(&fx.path, "redo");
    assert_eq!(read(&top, "f"), FILE.replace("two", "both"));
}

#[cfg(unix)]
#[test]
fn rerere_does_not_substitute_the_stored_blob_when_git_fails_or_returns_other_bytes() {
    for fail in [true, false] {
        let fx = repo();
        let (one, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
        let (two, top, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
        upstream(&fx, "f", &FILE.replace("two", "upstream"));
        change(&fx.path, &["rebase", &one], 0);
        change(&fx.path, &["resolve", &one], 0);
        solve(&ws, "f", "both\n");
        change(&fx.path, &["resolve", &one, "--done"], 0);
        change(&fx.path, &["rebase", &two], 0);
        let fixture = tempfile::tempdir().unwrap();
        let script = if fail {
            "exit 1"
        } else {
            r#"if test -f file && ! grep -q '^<<<<<<<' file; then printf 'spoofed\n' >file; fi"#
        };
        let path = super::change::fake_git_wrapping(fixture.path(), " rerere", ":", script);
        let open = super::change::json_with_path(&fx.path, &["resolve", &two], &path, 0);
        assert_eq!(
            open["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 0,
            "{fail}: {open}"
        );
        assert!(read(&top, "f").contains("STW conflict"));
    }
}

#[test]
fn rerere_leaves_two_different_answers_for_the_user() {
    let fx = repo();
    let mut changes = Vec::new();
    for _ in 0..3 {
        changes.push(saved(&fx, "f", &FILE.replace("two", "mine")));
    }
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    for (id, _, _) in &changes {
        change(&fx.path, &["rebase", id], 0);
    }
    let (third, folder, _) = changes.pop().unwrap();
    for (id, _, _) in &changes {
        change(&fx.path, &["resolve", id], 0);
    }
    for ((id, ws, _), answer) in changes.iter().zip(["one way\n", "another way\n"]) {
        solve(ws, "f", answer);
        change(&fx.path, &["resolve", id, "--done"], 0);
    }
    let open = change(&fx.path, &["resolve", &third], 0);
    assert_eq!(
        open["data"]["items"][0]["changes"][0]["resolved_by_rerere"], 0,
        "{open}"
    );
    assert!(read(&folder, "f").contains("STW conflict"));
}

#[test]
fn a_conflict_is_opened_solved_and_taken_back() {
    let (fx, id, ws) = conflicted();
    let conflicted = head(&ws);
    let out = stw(&fx.path, &["resolve", &id]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let shown = text(&out);
    assert!(shown.contains("f"), "{shown}");
    assert!(
        shown.contains(&format!("stw change resolve {id} --done")),
        "{shown}"
    );
    assert_eq!(saved_head(&fx, &id), conflicted);
    assert!(read(&ws, "f").contains("STW conflict 1 of 1"));
    // open twice is the same
    change(&fx.path, &["resolve", &id], 0);
    assert!(conflicts(&fx, &id)[0]
        .as_str()
        .unwrap()
        .contains("resolve open"));
    for args in [
        vec!["save", id.as_str()],
        vec!["rebase", &id],
        vec!["land", &id, "--into", "main"],
    ] {
        let doc = change(&fx.path, &args, 2);
        assert_eq!(doc["error"]["code"], "resolve-open", "{args:?}: {doc}");
        assert!(
            doc.to_string()
                .contains(&format!("stw change resolve {id} --done")),
            "{doc}"
        );
    }
    refused(&ws, &["commit", "-m", "x"], "resolve-open");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&ws)
        .arg("undo")
        .output()
        .unwrap();
    assert_ne!(out.status.code(), Some(0), "{out:?}");
    assert!(text(&out).contains("--abort"), "{out:?}");

    refused(&fx.path, &["resolve", &id, "--done"], "resolve-open-blocks");
    // the call that only shows it leaves the edits alone
    std::fs::write(ws.join("keep"), "edited\n").unwrap();
    change(&fx.path, &["resolve", &id], 0);
    git(&ws, &["checkout", "-q", "--", "keep"]);
    solve(&ws, "f", "both\n");
    let done = change(&fx.path, &["resolve", &id, "--done"], 0);
    let new = done["data"]["items"][0]["changes"][0]["after"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["before"], conflicted,
        "{done}"
    );
    assert_ne!(new, conflicted);
    assert_eq!(
        (head(&ws), saved_head(&fx, &id)),
        (new.clone(), new.clone())
    );
    assert_eq!(read(&ws, "f"), FILE.replace("two", "both"));
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    assert_eq!(conflicts(&fx, &id), serde_json::json!([]));
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["next_conflict"],
        Value::Null,
        "{done}"
    );

    undo(&ws, "undo");
    assert!(read(&ws, "f").contains("STW conflict"));
    assert_eq!(conflicts(&fx, &id), serde_json::json!(["f"]));
    undo(&ws, "redo");
    assert_eq!(read(&ws, "f"), FILE.replace("two", "both"));
    assert_eq!(conflicts(&fx, &id), serde_json::json!([]));
    // and once more from the stand that undo brought back
    undo(&ws, "undo");
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "other\n");
    change(&fx.path, &["resolve", &id, "--done"], 0);
    assert_eq!(read(&ws, "f"), FILE.replace("two", "other"));
    assert_eq!(conflicts(&fx, &id), serde_json::json!([]));
    // a later rebase does not bring the solved conflict back
    upstream(&fx, "up", "up\n");
    change(&fx.path, &["rebase", &id], 0);
    assert_eq!(conflicts(&fx, &id), serde_json::json!([]));
    change(&fx.path, &["land", &id, "--into", "main"], 0);
}

#[test]
fn abort_keeps_the_edits_and_leaves_the_conflict() {
    let (fx, id, ws) = conflicted();
    let before = head(&ws);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "half done\n");
    std::fs::write(ws.join("loose"), "loose\n").unwrap();
    let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
    let kept = done["data"]["items"][0]["changes"][0]["kept"]
        .as_str()
        .unwrap();
    assert!(git(&fx.path, &["show", &format!("{kept}:f")]).contains("half done"));
    assert_eq!(head(&ws), before);
    assert_eq!(read(&ws, "loose"), "loose\n");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "?? loose");
    assert_eq!(conflicts(&fx, &id), serde_json::json!(["f"]));
    refused(&fx.path, &["resolve", &id, "--abort"], "resolve-not-open");
    refused(&fx.path, &["resolve", &id, "--done"], "resolve-not-open");
    // nothing edited: nothing to keep
    std::fs::remove_file(ws.join("loose")).unwrap();
    change(&fx.path, &["resolve", &id], 0);
    let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["kept"],
        Value::Null,
        "{done}"
    );
}

#[test]
fn conflicts_of_two_commits_come_one_after_the_other_without_nested_markers() {
    let fx = repo();
    let first = FILE.replace("two", "mine");
    let (id, ws, _) = saved(&fx, "f", &first);
    let second = first.replace("mine", "mine again").replace("six", "my six");
    commit(&ws, "f", &second, "Second");
    commit(&ws, "other", "other\n", "Third");
    change(&ws, &["save", &id], 0);
    upstream(
        &fx,
        "f",
        &FILE.replace("two", "upstream").replace("six", "their six"),
    );
    change(&fx.path, &["rebase", &id], 0);
    commit(&ws, "own", "own\n", "Own");
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "one\n");
    std::fs::write(
        ws.join("f"),
        FILE.replace("two", "solved").replace("six", "their six"),
    )
    .unwrap();
    let done = change(&fx.path, &["resolve", &id, "--done"], 0);
    assert_ne!(
        done["data"]["items"][0]["changes"][0]["next_conflict"],
        Value::Null,
        "{done}"
    );
    let now = read(&ws, "f");
    assert_eq!(now.matches("STW conflict").count(), 2, "{now}");
    assert_eq!(now.matches("<<<<<<<").count(), 2, "{now}");
    change(&fx.path, &["resolve", &id], 0);
    let view = read(&ws, "f");
    assert!(
        view.contains("solved") && view.contains("mine again"),
        "{view}"
    );
    let solved = FILE
        .replace("two", "solved twice")
        .replace("six", "both sixes");
    std::fs::write(ws.join("f"), &solved).unwrap();
    let done = change(&fx.path, &["resolve", &id, "--done"], 0);
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["next_conflict"],
        Value::Null,
        "{done}"
    );
    assert_eq!(read(&ws, "f"), solved);
    assert_eq!(read(&ws, "other"), "other\n");
    assert_eq!(
        git(&ws, &["log", "--format=%s", "-4"]),
        "Own\nThird\nSecond\nWork"
    );
    assert_eq!(read(&ws, "own"), "own\n");
    assert_eq!(conflicts(&fx, &id), serde_json::json!([]));
    // each step is taken back on its own
    undo(&ws, "undo");
    assert_eq!(conflicts(&fx, &id), serde_json::json!(["f"]));
    undo(&ws, "undo");
    assert_eq!(read(&ws, "f").matches("STW conflict").count(), 2);
}

#[test]
fn resolve_names_a_blocked_parent_separately() {
    let (fx, id, ws) = cell("conflict", "file");
    let folder = ws.join("a");
    std::fs::create_dir(folder.join(".git")).unwrap();
    let report = change(&fx.path, &["resolve", &id], 0);
    let row = &report["data"]["items"][0]["changes"][0]["files"][0];
    assert_eq!(row["blocked_parent"], "a", "{report}");
    assert!(row.get("non_regular").is_none(), "{report}");
    assert!(row.get("missing").is_none(), "{report}");
    let shown = text(&stw(&fx.path, &["resolve", &id]));
    assert!(shown.contains("blocked by a"), "{shown}");
    std::fs::rename(&folder, ws.join("original")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(ws.join("original"), &folder).unwrap();
        let report = change(&fx.path, &["resolve", &id], 0);
        let row = &report["data"]["items"][0]["changes"][0]["files"][0];
        assert_eq!(row["blocked_parent"], "a", "{report}");
        assert!(row.get("missing").is_none(), "{report}");
        std::fs::remove_file(&folder).unwrap();
    }
    std::fs::write(&folder, "replacement").unwrap();
    let report = change(&fx.path, &["resolve", &id], 0);
    let row = &report["data"]["items"][0]["changes"][0]["files"][0];
    assert_eq!(row["blocked_parent"], "a", "{report}");
    assert_eq!(row["missing"], true, "{report}");
    assert!(row.get("non_regular").is_none(), "{report}");
}

#[cfg(unix)]
#[test]
fn resolve_names_an_unreadable_view_and_requests_read_access() {
    use std::os::unix::fs::PermissionsExt;
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    let path = ws.join("f");
    let original = path.metadata().unwrap().permissions();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0)).unwrap();
    if std::fs::read(&path).is_ok() {
        std::fs::set_permissions(path, original).unwrap();
        return;
    }
    let report = change(&fx.path, &["resolve", &id], 0);
    let shown = text(&stw(&fx.path, &["resolve", &id]));
    std::fs::set_permissions(path, original).unwrap();
    assert_eq!(
        report["data"]["items"][0]["changes"][0]["files"][0]["unreadable"], true,
        "{report}"
    );
    assert!(shown.contains("make the file readable"), "{shown}");
}

#[test]
fn resolve_distinguishes_non_regular_paths_from_missing_files() {
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    let path = ws.join("f");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let report = change(&fx.path, &["resolve", &id], 0);
    let row = &report["data"]["items"][0]["changes"][0]["files"][0];
    assert!(row.get("missing").is_none(), "{report}");
    assert_eq!(row["non_regular"], true, "{report}");
    #[cfg(unix)]
    {
        std::fs::remove_dir(&path).unwrap();
        std::os::unix::fs::symlink("absent", &path).unwrap();
        let report = change(&fx.path, &["resolve", &id], 0);
        let row = &report["data"]["items"][0]["changes"][0]["files"][0];
        assert!(row.get("missing").is_none(), "{report}");
        assert_eq!(row["non_regular"], true, "{report}");
    }
}

#[test]
fn a_damaged_view_is_refused_and_nothing_is_written() {
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    let view = read(&ws, "f");
    for damaged in [
        view.replace("one\n", "ONE\n"),
        view.replacen("<<<<<<<", "<<<<<", 1),
    ] {
        std::fs::write(ws.join("f"), &damaged).unwrap();
        let open = change(&fx.path, &["resolve", &id], 0);
        assert_eq!(
            open["data"]["items"][0]["changes"][0]["files"][0]["damaged"], true,
            "{open}"
        );
        let shown = text(&stw(&fx.path, &["resolve", &id]));
        assert!(shown.contains("damaged"), "{shown}");
        refused(
            &fx.path,
            &["resolve", &id, "--done"],
            "resolve-parse-mismatch",
        );
        assert_eq!(read(&ws, "f"), damaged);
    }
    std::fs::remove_file(ws.join("f")).unwrap();
    let missing = change(&fx.path, &["resolve", &id], 0);
    assert_eq!(
        missing["data"]["items"][0]["changes"][0]["files"][0]["missing"], true,
        "{missing}"
    );
    let shown = text(&stw(&fx.path, &["resolve", &id]));
    assert!(shown.contains("--done f"), "{shown}");
    let message = refused(&fx.path, &["resolve", &id, "--done"], "resolve-confirm");
    assert!(message.contains("f"), "{message}");
}

#[test]
fn files_without_a_last_line_end_and_with_crlf_keep_their_bytes() {
    for (base, mine, theirs, solved) in [
        ("a\nb", "a\nmine", "a\ntheirs", "a\nsolved"),
        (
            "a\r\nb\r\n",
            "a\r\nmine\r\n",
            "a\r\ntheirs\r\n",
            "a\r\nsolved\r\n",
        ),
    ] {
        let fx = repo();
        upstream(&fx, "n", base);
        let (id, ws, _) = saved(&fx, "n", mine);
        upstream(&fx, "n", theirs);
        change(&fx.path, &["rebase", &id], 0);
        change(&fx.path, &["resolve", &id], 0);
        std::fs::write(ws.join("n"), solved).unwrap();
        change(&fx.path, &["resolve", &id, "--done"], 0);
        assert_eq!(std::fs::read(ws.join("n")).unwrap(), solved.as_bytes());
    }
}

#[test]
fn a_binary_file_and_a_deleted_one_are_confirmed_by_name() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "b", "\0mine");
    std::fs::write(ws.join("keep"), "mine\n").unwrap();
    commit(&ws, "keep", "mine\n", "Keep");
    change(&ws, &["save", &id], 0);
    git(&fx.path, &["rm", "-q", "keep"]);
    upstream(&fx, "b", "\0theirs");
    change(&fx.path, &["rebase", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    let message = refused(&fx.path, &["resolve", &id, "--done"], "resolve-confirm");
    assert!(message.contains("b"), "{message}");
    let message = refused(
        &fx.path,
        &["resolve", &id, "--done", "nothing"],
        "not-in-conflict",
    );
    assert!(message.contains("nothing"), "{message}");
    std::fs::write(ws.join("b"), "\0both").unwrap();
    let done = change(&ws, &["resolve", &id, "--done", "b"], 0);
    assert_ne!(
        done["data"]["items"][0]["changes"][0]["next_conflict"],
        Value::Null,
        "{done}"
    );
    change(&fx.path, &["resolve", &id], 0);
    std::fs::remove_file(ws.join("keep")).ok();
    change(&ws, &["resolve", &id, "--done", "keep"], 0);
    assert!(!ws.join("keep").exists());
    assert_eq!(std::fs::read(ws.join("b")).unwrap(), b"\0both");
    assert_eq!(conflicts(&fx, &id), serde_json::json!([]));
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
}

#[test]
fn a_renamed_file_is_solved_under_its_new_name() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    git(&fx.path, &["mv", "f", "g"]);
    upstream(&fx, "g", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    let opened = text(&stw(&fx.path, &["resolve", &id]));
    assert!(opened.contains("g (was f)"), "{opened}");
    solve(&ws, "g", "both\n");
    change(&fx.path, &["resolve", &id, "--done"], 0);
    assert_eq!(read(&ws, "g"), FILE.replace("two", "both"));
    assert!(!ws.join("f").exists());
}

#[test]
fn a_commit_made_while_open_is_kept_and_the_files_decide() {
    for amend in [false, true] {
        let (fx, id, ws) = conflicted();
        change(&fx.path, &["resolve", &id], 0);
        solve(&ws, "f", "by commit\n");
        let mut args = vec!["commit", "-qam", "My own message"];
        if amend {
            args.push("--amend");
        }
        git(&ws, &args);
        let own = head(&ws);
        solve(&ws, "f", "unused\n");
        let done = change(&fx.path, &["resolve", &id, "--done"], 0);
        assert_eq!(read(&ws, "f"), FILE.replace("two", "by commit"));
        let kept = done["data"]["items"][0]["changes"][0]["kept"]
            .as_str()
            .unwrap();
        assert_eq!(git(&fx.path, &["rev-parse", &format!("{kept}^1")]), own);
        assert_eq!(git(&ws, &["log", "--format=%s", "-1"]), "Work");
    }
}

#[test]
fn a_commit_with_other_files_is_refused_with_the_way_out() {
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    let conflict = head(&ws);
    solve(&ws, "f", "solved\n");
    gcommit(&ws, "side", "side\n", "Both");
    let message = refused(
        &fx.path,
        &["resolve", &id, "--done"],
        "resolve-foreign-files",
    );
    assert!(message.contains("side"), "{message}");
    assert!(
        message.contains(&format!("git reset --soft {conflict}")),
        "{message}"
    );
    git(&ws, &["reset", "--soft", &conflict]);
    change(&fx.path, &["resolve", &id, "--done"], 0);
    assert_eq!(read(&ws, "side"), "side\n");
    assert_eq!(read(&ws, "f"), FILE.replace("two", "solved"));
}

#[test]
fn unsaved_files_beside_stay_and_are_no_part_of_the_resolution() {
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "solved\n");
    std::fs::write(ws.join("keep"), "edited\n").unwrap();
    std::fs::write(ws.join("staged"), "staged\n").unwrap();
    git(&ws, &["add", "staged"]);
    std::fs::write(ws.join("loose"), "loose\n").unwrap();
    change(&fx.path, &["resolve", &id, "--done"], 0);
    assert_eq!(read(&ws, "keep"), "edited\n");
    assert_eq!(read(&ws, "staged"), "staged\n");
    assert_eq!(read(&ws, "loose"), "loose\n");
    assert_eq!(git(&ws, &["show", "HEAD:keep"]), "k");
}

#[test]
fn a_later_commit_of_ones_own_is_carried_unless_it_touches_the_conflict() {
    let (fx, id, ws) = conflicted();
    commit(&ws, "later", "later\n", "Later");
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "solved\n");
    change(&fx.path, &["resolve", &id, "--done"], 0);
    assert_eq!(read(&ws, "later"), "later\n");
    assert_eq!(read(&ws, "f"), FILE.replace("two", "solved"));

    let (fx, id, ws) = conflicted();
    let touched = read(&ws, "f").replace("one\n", "ONE\n");
    commit(&ws, "f", &touched, "Later");
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "solved\n");
    refused(
        &fx.path,
        &["resolve", &id, "--done"],
        "resolve-later-commit",
    );
    let doc = change(&fx.path, &["resolve", &id, "--done"], 2);
    let abort = format!("stw change resolve {id} --abort");
    assert!(
        doc["error"]["message"].as_str().unwrap().contains(&abort),
        "{doc}"
    );
    assert!(doc.to_string().matches(&abort).count() > 1, "{doc}");
    assert_eq!(read(&ws, "f"), FILE.replace("two", "solved"));

    // a line far from the blocks: the commit would be replayed cleanly, and is refused all the same
    let long: String = (1..40).map(|n| format!("line {n}\n")).collect();
    let (fx, id, ws) = {
        let fx = repo();
        upstream(&fx, "l", &long);
        let (id, ws, _) = saved(&fx, "l", &long.replace("line 2\n", "mine\n"));
        upstream(&fx, "l", &long.replace("line 2\n", "theirs\n"));
        change(&fx.path, &["rebase", &id], 0);
        (fx, id, ws)
    };
    let far = read(&ws, "l").replace("line 35\n", "far away\n");
    commit(&ws, "l", &far, "Later");
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "l", "solved\n");
    let at = saved_head(&fx, &id);
    refused(
        &fx.path,
        &["resolve", &id, "--done"],
        "resolve-later-commit",
    );
    assert_eq!(saved_head(&fx, &id), at);
}

#[test]
fn a_rewritten_conflict_commit_is_refused() {
    let (fx, id, ws) = conflicted();
    git(
        &ws,
        &["commit", "-q", "--amend", "-m", "Reworded\n\nchanged"],
    );
    change(&ws, &["save", &id], 0);
    refused(&fx.path, &["resolve", &id], "resolve-rewritten");
}

#[test]
fn a_call_from_below_the_worktree_and_from_another_one_works() {
    let fx = repo();
    std::fs::create_dir(fx.path.join("d")).unwrap();
    upstream(&fx, "d/x", "a\n");
    let (id, ws, _) = saved(&fx, "d/x", "mine\n");
    upstream(&fx, "d/x", "theirs\n");
    change(&fx.path, &["rebase", &id], 0);
    let (_, other, _) = saved(&fx, "work", "work\n");
    change(&other, &["resolve", &id], 0);
    solve(&ws, "d/x", "solved\n");
    change(&ws.join("d"), &["resolve", &id, "--done", "x"], 0);
    assert_eq!(read(&ws, "d/x"), "solved\n");
}

/// A stop at every point of `--done` that writes: the next call finishes it.
#[test]
fn a_killed_done_is_finished_by_the_next_call() {
    for point in [
        "resolve-after-records",
        "resolve-after-note",
        "resolve-after-restore",
        "resolve-after-reset",
    ] {
        let (fx, id, ws) = conflicted();
        change(&fx.path, &["resolve", &id], 0);
        solve(&ws, "f", "solved\n");
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_UNDO_KILL_AT", point)
            .args(["change", "resolve", &id, "--done"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{point}: {out:?}");
        if point == "resolve-after-records" {
            // nothing of the worktree is gone yet: the call is simply made again
            assert_eq!(read(&ws, "f"), FILE.replace("two", "solved"), "{point}");
        }
        change(&fx.path, &["resolve", &id, "--done"], 0);
        assert_eq!(read(&ws, "f"), FILE.replace("two", "solved"), "{point}");
        assert_eq!(head(&ws), saved_head(&fx, &id), "{point}");
        assert_eq!(conflicts(&fx, &id), serde_json::json!([]), "{point}");
        assert_eq!(git(&ws, &["status", "--porcelain"]), "", "{point}");
        undo(&ws, "undo");
        assert_eq!(conflicts(&fx, &id), serde_json::json!(["f"]), "{point}");
    }
}

/// A stop while it opens or leaves: the same call once more does it.
#[test]
fn a_killed_open_or_abort_is_finished_by_the_next_call() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    commit(&ws, "other", "other\n", "Second");
    change(&ws, &["save", &id], 0);
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    let at_head = head(&ws);
    let killed = |point: &str, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&fx.path)
            .env("STW_UNDO_KILL_AT", point)
            .args(["change", "resolve", &id])
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{point}: {out:?}");
    };
    killed("resolve-open-after-note", &[]);
    assert_eq!(head(&ws), at_head);
    // nothing records the head of an open resolve on the way to a landing
    change(&fx.path, &["resolve", &id], 0);
    refused(&fx.path, &["land", &id, "--into", "main"], "resolve-open");
    assert_eq!(saved_head(&fx, &id), at_head);
    // a file of one's own where the finished head has one is not overwritten
    std::fs::write(ws.join("other"), "mine\n").unwrap();
    solve(&ws, "f", "solved\n");
    refused(&fx.path, &["resolve", &id, "--done"], "resolve-in-the-way");
    assert_eq!(read(&ws, "other"), "mine\n");
    std::fs::remove_file(ws.join("other")).unwrap();
    change(&fx.path, &["resolve", &id, "--abort"], 0);
    killed("resolve-open-after-note", &[]);
    refused(&fx.path, &["save", &id], "resolve-open");
    change(&fx.path, &["resolve", &id], 0);
    assert_ne!(head(&ws), at_head);
    solve(&ws, "f", "solved\n");
    killed("resolve-abort-after-restore", &["--abort"]);
    change(&fx.path, &["resolve", &id, "--abort"], 0);
    assert_eq!(head(&ws), at_head);
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
    assert_eq!(conflicts(&fx, &id), serde_json::json!(["f"]));
}

#[test]
fn a_reword_waits_until_the_conflict_is_resolved() {
    let (fx, id, ws) = conflicted();
    let at = head(&ws);
    let reword = ["rewrite", "reword", &at, "-m", "Other words"];
    let message = refused(&ws, &reword, "conflicted");
    assert!(
        message.contains(&format!("stw change resolve {id}")),
        "{message}"
    );
    change(&fx.path, &["resolve", &id], 0);
    refused(&ws, &reword, "resolve-open");
    solve(&ws, "f", "solved\n");
    change(&fx.path, &["resolve", &id, "--done"], 0);
    let at = head(&ws);
    let plan = change(&ws, &["rewrite", "reword", &at, "-m", "Other words"], 0);
    let sum = plan["plan_sum"]
        .as_str()
        .unwrap_or_else(|| panic!("{plan}"));
    change(
        &ws,
        &[
            "rewrite",
            "reword",
            &at,
            "-m",
            "Other words",
            "--apply",
            "--plan-sum",
            sum,
        ],
        0,
    );
    assert_eq!(git(&ws, &["log", "--format=%s", "-1"]), "Other words");
    assert_eq!(conflicts(&fx, &id), serde_json::json!([]));
}

fn backups(fx: &Fx, id: &str) -> Vec<String> {
    let prefix = format!("refs/stw/resolve-backup/{id}/");
    git(&fx.path, &["for-each-ref", "--format=%(refname)", &prefix])
        .lines()
        .map(str::to_string)
        .collect()
}

#[test]
fn a_missing_worktree_folder_has_a_way_out() {
    let (fx, id, ws) = conflicted();
    let saved = saved_head(&fx, &id);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "own\n");
    git(&ws, &["commit", "-qam", "Mine"]);
    let own = head(&ws);
    std::fs::remove_dir_all(&ws).unwrap();
    let abort = format!("stw change resolve {id} --abort");
    for args in [vec!["resolve", id.as_str()], vec!["resolve", &id, "--done"]] {
        let message = refused(&fx.path, &args, "no-worktree");
        assert!(message.contains(&abort), "{message}");
    }
    let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
    let kept = done["data"]["items"][0]["changes"][0]["kept"]
        .as_str()
        .unwrap();
    assert_eq!(git(&fx.path, &["rev-parse", &format!("{kept}^1")]), own);
    assert_eq!(saved_head(&fx, &id), saved);
    assert_eq!(conflicts(&fx, &id), serde_json::json!(["f"]));
    change(&fx.path, &["abandon", &id], 0);
    let shown_head =
        |id: &str, fx: &Fx| change(&fx.path, &["show", id], 0)["data"]["change"]["head"].clone();
    assert_eq!(shown_head(&id, &fx), saved.as_str());

    // what the gone folder held is kept and named by abandon
    for json in [true, false] {
        let (fx, id, ws) = conflicted();
        change(&fx.path, &["resolve", &id], 0);
        solve(&ws, "f", "own\n");
        git(&ws, &["commit", "-qam", "Mine"]);
        let own = head(&ws);
        std::fs::remove_dir_all(&ws).unwrap();
        let shown = if json {
            let done = change(&fx.path, &["abandon", &id], 0);
            done["data"]["items"][0]["changes"][0]["resolve_kept"]
                .as_str()
                .unwrap()
                .to_string()
        } else {
            let out = text(&stw(&fx.path, &["abandon", &id]));
            let (_, after) = out.split_once("is kept in ").unwrap();
            after.split(':').next().unwrap().to_string()
        };
        assert_eq!(git(&fx.path, &["rev-parse", &format!("{shown}^1")]), own);
    }

    for discard in [false, true] {
        let (fx, id, ws) = conflicted();
        let saved = saved_head(&fx, &id);
        change(&fx.path, &["resolve", &id], 0);
        std::fs::remove_dir_all(&ws).unwrap();
        let mut args = vec!["abandon", id.as_str()];
        if discard {
            args.push("--discard");
        }
        change(&fx.path, &args, 0);
        let shown = change(&fx.path, &["show", &id], 0);
        assert_eq!(
            shown["data"]["change"]["head"],
            saved.as_str(),
            "{discard}: {shown}"
        );
    }
}

#[test]
fn a_stopped_done_is_finished_without_the_folder() {
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "solved\n");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "resolve-after-note")
        .args(["change", "resolve", &id, "--done"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    std::fs::remove_dir_all(&ws).unwrap();
    change(&fx.path, &["resolve", &id], 0);
    assert_eq!(conflicts(&fx, &id), serde_json::json!([]));
    let new = saved_head(&fx, &id);
    let shown = change(&fx.path, &["show", &id], 0);
    let sets = shown["data"]["change"]["patch_sets"].as_array().unwrap();
    let last = sets.last().unwrap();
    assert_eq!(last["head"], new);
    assert_eq!(
        last["base"],
        serde_json::json!({"state":"ok", "value":head(&fx.path)})
    );
    let solved = git(&fx.path, &["show", &format!("{new}:f")]);
    assert_eq!(solved, FILE.replace("two", "solved").trim_end());
}

#[test]
fn done_and_abort_delete_nothing_of_ones_own() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    git(&fx.path, &["mv", "f", "g"]);
    upstream(&fx, "g", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "g", "both\n");
    std::fs::write(ws.join("f"), "my own file\n").unwrap();
    let message = refused(&fx.path, &["resolve", &id, "--done"], "resolve-in-the-way");
    assert!(
        message.contains("f;") || message.contains("f "),
        "{message}"
    );
    assert_eq!(read(&ws, "f"), "my own file\n");
    std::fs::remove_file(ws.join("f")).unwrap();

    std::fs::write(ws.join("keep"), "staged\n").unwrap();
    git(&ws, &["add", "keep"]);
    std::fs::write(ws.join("keep"), "newer\n").unwrap();
    let message = refused(&fx.path, &["resolve", &id, "--done"], "resolve-staged");
    assert!(message.contains("keep"), "{message}");
    assert_eq!(git(&ws, &["show", ":keep"]), "staged");
    assert_eq!(read(&ws, "keep"), "newer\n");
    assert_eq!(read(&ws, "g"), FILE.replace("two", "both"));
    assert!(backups(&fx, &id).is_empty());
    // leaving moves nothing here
    change(&fx.path, &["resolve", &id, "--abort"], 0);
    assert_eq!(git(&ws, &["show", ":keep"]), "staged");
    assert_eq!(read(&ws, "keep"), "newer\n");
}

#[test]
fn a_named_file_with_marker_lines_is_not_taken() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "b", "\0mine");
    upstream(&fx, "b", "\0theirs");
    change(&fx.path, &["rebase", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    std::fs::write(ws.join("b"), "<<<<<<< STW conflict 1 of 1\nx\n").unwrap();
    let message = refused(
        &fx.path,
        &["resolve", &id, "--done", "b"],
        "resolve-open-blocks",
    );
    assert!(message.contains("b"), "{message}");
    assert_eq!(conflicts(&fx, &id), serde_json::json!(["b (resolve open)"]));
}

#[test]
fn a_submodule_conflict_is_not_opened() {
    let fx = repo();
    let link = |dir: &Path, digit: &str, subject: &str| {
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let entry = format!("160000,{},sub", digit.repeat(40));
        git(dir, &["update-index", "--add", "--cacheinfo", &entry]);
        git(dir, &["commit", "-qm", subject]);
    };
    link(&fx.path, "1", "add sub");
    let (id, ws) = super::change::start(&fx.path);
    link(&ws, "2", "Work");
    change(&ws, &["save", &id], 0);
    link(&fx.path, "3", "Upstream");
    change(&fx.path, &["rebase", &id], 0);
    let at = head(&ws);
    let message = refused(&fx.path, &["resolve", &id], "resolve-unsupported");
    assert!(message.contains("stw undo"), "{message}");
    assert_eq!(head(&ws), at);
    refused(&fx.path, &["resolve", &id, "--abort"], "resolve-not-open");
}

#[test]
fn backups_take_the_next_free_number_and_only_ten_stay() {
    let (fx, id, ws) = conflicted();
    let once = |text: &str| {
        change(&fx.path, &["resolve", &id], 0);
        solve(&ws, "f", text);
        change(&fx.path, &["resolve", &id, "--abort"], 0);
    };
    once("a\n");
    once("b\n");
    let first = backups(&fx, &id);
    assert_eq!(first.len(), 2);
    git(&fx.path, &["update-ref", "-d", &first[0]]);
    once("c\n");
    for n in 0..10 {
        once(&format!("{n}\n"));
    }
    let left = backups(&fx, &id);
    assert_eq!(left.len(), 10, "{left:?}");
    assert!(left.iter().any(|name| name.ends_with("/13")), "{left:?}");
}

/// A rename conflict that is open and solved, with a file of one's own under the old name.
fn renamed() -> (Fx, String, PathBuf) {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    git(&fx.path, &["mv", "f", "g"]);
    upstream(&fx, "g", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "g", "both\n");
    (fx, id, ws)
}

fn record_refs(fx: &Fx) -> String {
    git(&fx.path, &["for-each-ref", "refs/stw/data/conflicts"])
}

#[test]
fn abort_leaves_a_file_of_ones_own_under_an_old_name() {
    for staged in [false, true] {
        let (fx, id, ws) = renamed();
        std::fs::write(ws.join("f"), "my own file\n").unwrap();
        if staged {
            git(&ws, &["add", "f"]);
        }
        let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
        assert_eq!(read(&ws, "f"), "my own file\n", "{staged}: {done}");
        assert_eq!(
            done["data"]["items"][0]["changes"][0]["left"],
            serde_json::json!(["f"]),
            "{done}"
        );
    }
}

#[test]
fn done_with_a_file_of_ones_own_writes_no_record() {
    let (fx, id, ws) = renamed();
    std::fs::write(ws.join("f"), "my own file\n").unwrap();
    let before = record_refs(&fx);
    refused(&fx.path, &["resolve", &id, "--done"], "resolve-in-the-way");
    assert_eq!(record_refs(&fx), before);
    assert_eq!(read(&ws, "f"), "my own file\n");
}

#[test]
fn a_stopped_done_leaves_a_file_of_ones_own() {
    let (fx, id, ws) = renamed();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "resolve-after-note")
        .args(["change", "resolve", &id, "--done"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    std::fs::write(ws.join("f"), "my own file\n").unwrap();
    refused(&fx.path, &["resolve", &id], "resolve-in-the-way");
    assert_eq!(read(&ws, "f"), "my own file\n");
    std::fs::remove_file(ws.join("f")).unwrap();
    change(&fx.path, &["resolve", &id], 0);
    assert_eq!(read(&ws, "g"), FILE.replace("two", "both"));
    // undo and redo of the finished step keep it too
    std::fs::write(ws.join("f"), "my own file\n").unwrap();
    for verb in ["undo", "redo"] {
        Command::new(env!("CARGO_BIN_EXE_stw"))
            .current_dir(&ws)
            .arg(verb)
            .output()
            .unwrap();
        assert_eq!(read(&ws, "f"), "my own file\n", "{verb}");
    }
}

#[test]
fn an_ignored_file_of_ones_own_is_not_overwritten_by_opening() {
    let fx = repo();
    let (id, ws) = super::change::start(&fx.path);
    commit(&ws, "extra", "one\n", "Add extra");
    commit(&ws, "f", &FILE.replace("two", "mine"), "Work");
    commit(&ws, ".gitignore", "extra\n", "Ignore");
    git(&ws, &["rm", "-q", "--cached", "extra"]);
    std::fs::remove_file(ws.join("extra")).unwrap();
    git(&ws, &["commit", "-qm", "Drop extra"]);
    change(&ws, &["save", &id], 0);
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    std::fs::write(ws.join("extra"), "ignored own\n").unwrap();
    change(&fx.path, &["resolve", &id], 2);
    assert_eq!(read(&ws, "extra"), "ignored own\n");
}

#[test]
fn a_rebase_with_a_conflict_names_resolve_first() {
    let fx = repo();
    let (id, _, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    let done = change(&fx.path, &["rebase", &id], 0);
    let command = format!("stw change resolve {id}");
    assert_eq!(done["next"][0]["command"], command.as_str(), "{done}");

    let (fx, id, _) = {
        let fx = repo();
        let (id, ws, head) = saved(&fx, "work", "work\n");
        upstream(&fx, "up", "up\n");
        (fx, id, (ws, head))
    };
    let out = text(&stw(&fx.path, &["rebase", &id]));
    assert!(!out.contains("change resolve"), "{out}");
}

/// The Change edits `f`, the new base takes `f` out of Git and ignores it; the conflict is open.
fn ignored() -> (Fx, String, PathBuf) {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    git(&fx.path, &["rm", "-q", "f"]);
    commit(&fx.path, ".gitignore", "f\n", "Ignore f");
    change(&fx.path, &["rebase", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    (fx, id, ws)
}

#[test]
fn a_named_file_is_taken_although_it_is_ignored() {
    for staged in [false, true] {
        let (fx, id, ws) = ignored();
        std::fs::write(ws.join("f"), "solved\n").unwrap();
        if staged {
            git(&ws, &["add", "-f", "f"]);
        }
        change(&fx.path, &["resolve", &id, "--done", "f"], 0);
        assert_eq!(read(&ws, "f"), "solved\n", "{staged}");
        assert_eq!(git(&ws, &["show", "HEAD:f"]), "solved", "{staged}");
        assert_eq!(git(&ws, &["status", "--porcelain"]), "", "{staged}");
    }
}

#[test]
fn abort_leads_out_over_an_ignored_file_of_ones_own() {
    for staged in [false, true] {
        let (fx, id, ws) = ignored();
        std::fs::write(ws.join("f"), "own\n").unwrap();
        if staged {
            git(&ws, &["add", "-f", "f"]);
        }
        let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
        assert_eq!(read(&ws, "f"), "own\n", "{staged}");
        assert_eq!(
            done["data"]["items"][0]["changes"][0]["left"],
            serde_json::json!(["f"]),
            "{done}"
        );
    }
}

#[test]
fn abort_names_a_folder_of_ones_own() {
    let (fx, id, ws) = ignored();
    std::fs::create_dir(ws.join("f")).unwrap();
    std::fs::write(ws.join("f/x"), "own\n").unwrap();
    let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
    assert_eq!(read(&ws, "f/x"), "own\n");
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["left"],
        serde_json::json!(["f"]),
        "{done}"
    );
}

/// The rename conflict; a later saved commit has `w`, the conflict commit has none. Open.
fn later_file() -> (Fx, String, PathBuf) {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    git(&fx.path, &["mv", "f", "g"]);
    upstream(&fx, "g", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    commit(&ws, "w", "saved\n", "Add w");
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    (fx, id, ws)
}

fn moved_to(done: &Value) -> PathBuf {
    PathBuf::from(
        done["data"]["items"][0]["changes"][0]["moved"][0]["to"]
            .as_str()
            .expect("moved"),
    )
}

/// A file, a folder or a link of one's own at `w`, untracked, ignored or staged. Returns the file that has `own`.
fn own_at_w(fx: &Fx, ws: &Path, kind: &str, state: &str) -> &'static str {
    let file = if kind == "folder" { "w/x" } else { "w" };
    match kind {
        "link" => std::os::unix::fs::symlink("own", ws.join("w")).unwrap(),
        _ => {
            std::fs::create_dir_all(ws.join(file).parent().unwrap()).unwrap();
            std::fs::write(ws.join(file), "own\n").unwrap();
        }
    }
    if state == "ignored" {
        std::fs::write(fx.path.join(".git/info/exclude"), ".worktrees\nw\n").unwrap();
    }
    if state == "staged" {
        git(ws, &["add", "-f", file]);
    }
    file
}

fn own_is_at(path: &Path, kind: &str) -> bool {
    match kind {
        "link" => std::fs::read_link(path).is_ok_and(|to| to == Path::new("own")),
        _ => std::fs::read_to_string(path).is_ok_and(|text| text == "own\n"),
    }
}

/// The one rule, for every kind of thing in the way: `--done` refuses and names it, `--abort` moves it to the trash,
/// also when it is stopped on the way, and `abandon` touches nothing.
#[test]
fn nothing_of_ones_own_is_removed_or_written_over() {
    for kind in ["file", "folder", "link"] {
        for state in ["untracked", "ignored", "staged"] {
            let case = format!("{kind} {state}");

            let (fx, id, ws) = later_file();
            solve(&ws, "g", "both\n");
            let file = own_at_w(&fx, &ws, kind, state);
            refused(&fx.path, &["abandon", &id], "resolve-open");
            let before = record_refs(&fx);
            let message = refused(&fx.path, &["resolve", &id, "--done"], "resolve-in-the-way");
            assert!(message.contains(file), "{case}: {message}");
            assert!(own_is_at(&ws.join(file), kind), "{case}");
            assert_eq!(record_refs(&fx), before, "{case}");

            let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
            assert_eq!(read(&ws, "w"), "saved\n", "{case}: {done}");
            let to = moved_to(&done);
            // stw prints real paths, also when the fixture is below a linked TMPDIR
            assert!(
                to.starts_with(real(&fx.path.join(".worktrees/.trash"))),
                "{case}"
            );
            assert!(own_is_at(&to.join(file), kind), "{case}: {done}");
            assert_eq!(
                done["data"]["items"][0]["changes"][0]["moved"][0]["names"],
                serde_json::json!(["w"]),
                "{case}"
            );

            let (fx, id, ws) = later_file();
            let file = own_at_w(&fx, &ws, kind, state);
            let out = Command::new(env!("CARGO_BIN_EXE_stw"))
                .current_dir(&fx.path)
                .env("STW_UNDO_KILL_AT", "resolve-abort-after-restore")
                .args(["change", "resolve", &id, "--abort"])
                .output()
                .unwrap();
            assert!(!out.status.success(), "{case}: {out:?}");
            let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
            assert_eq!(read(&ws, "w"), "saved\n", "{case}: {done}");
            let to = moved_to(&done);
            assert!(own_is_at(&to.join(file), kind), "{case}: {done}");
        }
    }
}

/// `f` of the new base is a file where the Change has a folder; open.
fn file_against_folder() -> (Fx, String, PathBuf) {
    let fx = repo();
    let (id, ws) = super::change::start(&fx.path);
    git(&ws, &["rm", "-q", "f"]);
    std::fs::create_dir(ws.join("f")).unwrap();
    commit(&ws, "f/x", "mine\n", "Work");
    change(&ws, &["save", &id], 0);
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    std::fs::write(fx.path.join(".git/info/exclude"), ".worktrees\n*.log\n").unwrap();
    std::fs::remove_file(ws.join("f")).ok();
    std::fs::create_dir_all(ws.join("f")).unwrap();
    std::fs::write(ws.join("f/x"), "wanted\n").unwrap();
    std::fs::write(ws.join("f/x.log"), "log\n").unwrap();
    (fx, id, ws)
}

#[test]
fn abort_moves_a_folder_with_an_ignored_file_and_never_commits_it() {
    let (fx, id, ws) = file_against_folder();
    let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
    let to = moved_to(&done);
    assert_eq!(read(&to, "f/x.log"), "log\n", "{done}");
    assert_eq!(read(&to, "f/x"), "wanted\n", "{done}");
    let kept = done["data"]["items"][0]["changes"][0]["kept"]
        .as_str()
        .unwrap();
    let held = git(&fx.path, &["ls-tree", "-r", "--name-only", kept]);
    assert!(held.contains("f/x") && !held.contains("x.log"), "{held}");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
}

#[test]
fn done_keeps_what_is_in_a_folder_that_stays_a_folder() {
    let (fx, id, ws) = file_against_folder();
    let done = change(&fx.path, &["resolve", &id, "--done", "f", "f/x"], 0);
    assert_eq!(read(&ws, "f/x"), "wanted\n", "{done}");
    assert_eq!(read(&ws, "f/x.log"), "log\n", "{done}");
    assert_eq!(git(&ws, &["show", "HEAD:f/x"]), "wanted");
    assert_eq!(git(&ws, &["status", "--porcelain"]), "");
}

#[test]
fn an_ignored_file_of_ones_own_gets_into_no_backup() {
    let (fx, id, ws) = ignored();
    std::fs::write(ws.join("f"), "secret\n").unwrap();
    let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
    assert_eq!(
        done["data"]["items"][0]["changes"][0]["left"],
        serde_json::json!(["f"]),
        "{done}"
    );
    for name in backups(&fx, &id) {
        let held = git(&fx.path, &["ls-tree", "-r", "--name-only", &name]);
        assert!(!held.lines().any(|line| line == "f"), "{held}");
    }
}

#[test]
fn abort_after_a_stopped_done_names_its_backup() {
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "solved\n");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "resolve-after-restore")
        .args(["change", "resolve", &id, "--done"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
    let kept = done["data"]["items"][0]["changes"][0]["kept"]
        .as_str()
        .expect("kept");
    assert!(git(&fx.path, &["show", &format!("{kept}:f")]).contains("solved"));
}

#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_is_refused_before_anything_moves() {
    use std::os::unix::ffi::OsStrExt;
    let refuse = |dir: &Path, args: &[&str]| {
        let doc = change(dir, args, 2);
        assert_eq!(doc["error"]["code"], "resolve-unsupported", "{doc}");
        assert_eq!(doc["writes"], serde_json::json!([]));
        doc["error"]["message"].as_str().unwrap().to_string()
    };
    let odd = std::ffi::OsStr::from_bytes(b"x\xff");
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    upstream(&fx, "f", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    std::fs::write(ws.join(odd), "theirs\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-qm", "Odd name"]);
    change(&ws, &["save", &id], 0);
    let at = head(&ws);
    let message = refuse(&fx.path, &["resolve", &id]);
    assert!(message.contains("x\\xff"), "{message}");
    assert_eq!(head(&ws), at);

    // added while the resolve is open: `--abort` refuses before it moves anything
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    let conflict = head(&ws);
    std::fs::write(ws.join(odd), "mine\n").unwrap();
    git(&ws, &["add", "-A"]);
    git(&ws, &["commit", "-qm", "Odd name"]);
    let own = head(&ws);
    let message = refuse(&fx.path, &["resolve", &id, "--abort"]);
    assert_eq!(head(&ws), own);
    let back = format!("git -C {} reset --keep {conflict}", ws.display());
    assert!(message.contains(&back), "{message}");
    let doc = change(&fx.path, &["resolve", &id, "--abort"], 2);
    assert_eq!(doc["error"]["next"][0]["command"], back.as_str(), "{doc}");
    git(&ws, &["reset", "-q", "--keep", &conflict]);
    change(&fx.path, &["resolve", &id, "--abort"], 0);
}

#[test]
fn a_resumed_done_compares_the_files_with_the_backup() {
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "solved\n");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "resolve-after-note")
        .args(["change", "resolve", &id, "--done"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    // edited, taken out of the index and ignored: in no backup, so it stays
    std::fs::write(ws.join("f"), "edited since\n").unwrap();
    git(&ws, &["rm", "-q", "--cached", "f"]);
    std::fs::write(fx.path.join(".git/info/exclude"), ".worktrees\nf\n").unwrap();
    refused(&fx.path, &["resolve", &id], "resolve-in-the-way");
    assert_eq!(read(&ws, "f"), "edited since\n");
}

#[test]
fn an_edit_after_a_stopped_done_is_named() {
    let (fx, id, ws) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    solve(&ws, "f", "solved\n");
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "resolve-after-note")
        .args(["change", "resolve", &id, "--done"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    std::fs::write(ws.join("f"), "edited since\n").unwrap();
    let done = change(&fx.path, &["resolve", &id], 0);
    let kept = done["data"]["items"][0]["changes"][0]["kept"]
        .as_str()
        .expect("kept");
    assert_eq!(
        git(&fx.path, &["show", &format!("{kept}:f")]),
        "edited since"
    );
    let refs = git(
        &fx.path,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            &format!("refs/stw/resolve-backup/{id}/"),
        ],
    );
    assert!(refs.lines().any(|oid| oid == kept), "{refs}");
}

#[test]
fn a_link_above_or_a_repository_of_ones_own_is_moved_or_refused() {
    for kind in ["link", "repository"] {
        let (fx, id, ws) = file_below_w();
        if kind == "link" {
            std::os::unix::fs::symlink(&fx.path, ws.join("w")).unwrap();
        } else {
            std::fs::create_dir_all(ws.join("w/x")).unwrap();
            git(&ws.join("w/x"), &["init", "-q"]);
            std::fs::write(ws.join("w/x/own"), "own\n").unwrap();
        }
        solve(&ws, "g", "both\n");
        let message = refused(&fx.path, &["resolve", &id, "--done"], "resolve-in-the-way");
        assert!(message.contains('w'), "{kind}: {message}");
        let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
        assert_eq!(read(&ws, "w/x"), "saved\n", "{kind}: {done}");
        let to = moved_to(&done);
        if kind == "link" {
            assert!(std::fs::read_link(to.join("w")).is_ok(), "{done}");
            assert!(!fx.path.join("x").exists());
        } else {
            assert_eq!(read(&to, "w/x/own"), "own\n", "{done}");
        }
    }
}

/// As `later_file`, the saved file being `w/x`.
fn file_below_w() -> (Fx, String, PathBuf) {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    git(&fx.path, &["mv", "f", "g"]);
    upstream(&fx, "g", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    std::fs::create_dir(ws.join("w")).unwrap();
    commit(&ws, "w/x", "saved\n", "Add w/x");
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    (fx, id, ws)
}

#[test]
fn every_place_in_the_trash_is_named_also_after_a_stop() {
    let fx = repo();
    let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
    git(&fx.path, &["mv", "f", "g"]);
    upstream(&fx, "g", &FILE.replace("two", "upstream"));
    change(&fx.path, &["rebase", &id], 0);
    commit(&ws, "v", "saved\n", "Add v");
    commit(&ws, "w", "saved\n", "Add w");
    change(&ws, &["save", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    std::fs::write(ws.join("v"), "own v\n").unwrap();
    std::fs::write(ws.join("w"), "own w\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_stw"))
        .current_dir(&fx.path)
        .env("STW_UNDO_KILL_AT", "resolve-abort-between-moves")
        .args(["change", "resolve", &id, "--abort"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
    let places = done["data"]["items"][0]["changes"][0]["moved"]
        .as_array()
        .unwrap();
    assert_eq!(places.len(), 2, "{done}");
    let at = |n: usize, file: &str| {
        Path::new(places[n]["to"].as_str().unwrap())
            .join(file)
            .exists()
    };
    assert!(at(0, "v") && at(1, "w"), "{done}");
    assert_eq!(places[0]["names"], serde_json::json!(["v"]), "{done}");
    assert_eq!(places[1]["names"], serde_json::json!(["w"]), "{done}");
}

#[test]
fn a_foreign_folder_in_the_trash_names_the_way_out() {
    let (fx, id, ws) = later_file();
    std::fs::write(ws.join("w"), "own\n").unwrap();
    change(&fx.path, &["resolve", &id, "--abort"], 0);
    std::fs::remove_dir_all(&ws).unwrap();
    change(&fx.path, &["abandon", &id], 0);
    let message = refused(&fx.path, &["reopen", &id], "trash-foreign");
    assert!(message.contains("--fresh"), "{message}");
    change(&fx.path, &["reopen", &id, "--fresh"], 0);
}

/// What a commit can have at a path; `conflict` is the file of the conflict itself.
const COMMITTED: [&str; 5] = ["nothing", "file", "link", "folder", "submodule"];
const OWN: [&str; 4] = ["file", "link", "folder", "repository"];

/// Remove whatever is at `path`, never following a link.
fn clear(path: &Path) {
    match path.symlink_metadata() {
        Ok(found) if found.is_dir() => std::fs::remove_dir_all(path).unwrap(),
        Ok(_) => std::fs::remove_file(path).unwrap(),
        Err(_) => {}
    }
}

/// Make `a/q` of the worktree `kind`, with content of `tag`, and commit it.
fn put(ws: &Path, kind: &str, tag: &str) {
    git(
        ws,
        &["rm", "-rfq", "--cached", "--ignore-unmatch", "--", "a/q"],
    );
    let path = ws.join("a/q");
    clear(&path);
    std::fs::create_dir_all(ws.join("a")).unwrap();
    match kind {
        "file" => std::fs::write(&path, format!("{tag}\n")).unwrap(),
        "link" => std::os::unix::fs::symlink(tag, &path).unwrap(),
        "folder" => {
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("x"), format!("{tag}\n")).unwrap();
        }
        "submodule" => {
            std::fs::create_dir(&path).unwrap();
            let digit = if tag == "head" { "1" } else { "2" };
            let link = format!("160000,{},a/q", digit.repeat(40));
            git(ws, &["update-index", "--add", "--cacheinfo", &link]);
        }
        _ => {}
    }
}

/// A resolve is open; HEAD has `head` at `a/q`, and the commit that comes after it `target`.
fn cell(head_kind: &str, target: &str) -> (Fx, String, PathBuf) {
    let fx = repo();
    std::fs::create_dir(fx.path.join("a")).unwrap();
    let conflict = head_kind == "conflict";
    if conflict {
        std::fs::write(fx.path.join("a/q"), FILE).unwrap();
    }
    commit(&fx.path, "a/keep", "keep\n", "Add a");
    let (id, ws) = super::change::start(&fx.path);
    if conflict {
        commit(&ws, "a/q", &FILE.replace("two", "mine"), "Work");
        change(&ws, &["save", &id], 0);
        upstream(&fx, "a/q", &FILE.replace("two", "upstream"));
    } else {
        put(&ws, head_kind, "head");
        commit(&ws, "f", &FILE.replace("two", "mine"), "Work");
        put(&ws, target, "target");
        commit(&ws, "w", "saved\n", "Next");
        change(&ws, &["save", &id], 0);
        upstream(&fx, "f", &FILE.replace("two", "upstream"));
    }
    change(&fx.path, &["rebase", &id], 0);
    change(&fx.path, &["resolve", &id], 0);
    (fx, id, ws)
}

/// Something of one's own at `spot`; returns each content with its path: a file's text, or `-> ` and a link's target.
fn own(fx: &Fx, ws: &Path, spot: &str, kind: &str) -> Vec<(String, String)> {
    let path = ws.join(spot);
    let folder = kind == "folder" || kind == "repository";
    if !(folder && path.symlink_metadata().is_ok_and(|m| m.is_dir())) {
        clear(&path);
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = |name: &str, text: &str| {
        std::fs::write(ws.join(name), text).unwrap();
        (name.to_string(), text.to_string())
    };
    match kind {
        "file" => vec![file(spot, "own file\n")],
        "link" => {
            let outside = fx.path.join("outside");
            std::fs::create_dir_all(outside.join("q")).unwrap();
            std::fs::write(outside.join("q/x"), "outside\n").unwrap();
            std::os::unix::fs::symlink(&outside, &path).unwrap();
            vec![(spot.to_string(), format!("-> {}", outside.display()))]
        }
        _ => {
            std::fs::create_dir_all(&path).unwrap();
            if kind == "repository" {
                git(&path, &["init", "-q"]);
            }
            let mut found = vec![file(&format!("{spot}/own"), "own\n")];
            if !path.join("x").is_dir() {
                found.push(file(&format!("{spot}/x"), "own x\n"));
            }
            found
        }
    }
}

/// Whether `path` below `root` has `content`, without a link on the way.
fn holds(root: &Path, path: &str, content: &str) -> bool {
    let through_link = path
        .match_indices('/')
        .any(|(at, _)| std::fs::read_link(root.join(&path[..at])).is_ok());
    let full = root.join(path);
    !through_link
        && match content.strip_prefix("-> ") {
            Some(to) => std::fs::read_link(full).is_ok_and(|found| found == Path::new(to)),
            None => {
                std::fs::read_link(&full).is_err()
                    && std::fs::read_to_string(full).is_ok_and(|text| text == content)
            }
        }
}

/// Whether a backup, or the solved commit, has `content` at `path`.
fn committed(fx: &Fx, ws: &Path, id: &str, path: &str, content: &str) -> bool {
    let content = content.strip_prefix("-> ").unwrap_or(content);
    backups(fx, id).into_iter().chain([head(ws)]).any(|commit| {
        let out = Command::new("git")
            .current_dir(&fx.path)
            .args(["cat-file", "blob", &format!("{commit}:{path}")])
            .output()
            .unwrap();
        out.status.success() && out.stdout == content.as_bytes()
    })
}

fn run_cell(head_kind: &str, target: &str, spot: &str, kind: &str, op: &str) {
    let (fx, id, ws) = cell(head_kind, target);
    if head_kind != "conflict" {
        solve(&ws, "f", "both\n");
    }
    let pieces = own(&fx, &ws, spot, kind);
    let out = stw(&fx.path, &["resolve", &id, op, "--json"]);
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    if !out.status.success() {
        // `--abort` always leads out
        assert_eq!(op, "--done", "{doc}");
        if head_kind != "conflict" {
            assert_eq!(doc["error"]["code"], "resolve-in-the-way", "{doc}");
        }
    }
    for (path, content) in &pieces {
        let moved = doc["data"]["items"][0]["changes"][0]["moved"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|place| holds(Path::new(place["to"].as_str().unwrap()), path, content));
        assert!(
            holds(&ws, path, content) || moved || committed(&fx, &ws, &id, path, content),
            "{path} is lost: {doc}"
        );
    }
}

/// Every kind of thing on disk, at a path that a move writes and one level above, against every kind that HEAD and
/// the target have there: each content of one's own is afterwards in place, in a backup or in the named trash.
#[test]
fn whatever_is_of_ones_own_is_in_place_saved_or_in_the_trash() {
    let mut cells = Vec::new();
    for head_kind in COMMITTED.into_iter().chain(["conflict"]) {
        for target in COMMITTED {
            // the file of the conflict has no other target; the same twice is no write
            let conflict = head_kind == "conflict";
            if (conflict && target != "file") || head_kind == target {
                continue;
            }
            for spot in ["a/q", "a"] {
                for kind in OWN {
                    for op in ["--done", "--abort"] {
                        cells.push((head_kind, target, spot, kind, op));
                    }
                }
            }
        }
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let failed = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(2, |n| n.get().min(8)) {
            scope.spawn(|| loop {
                let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(&(head_kind, target, spot, kind, op)) = cells.get(at) else {
                    break;
                };
                if let Err(panic) =
                    std::panic::catch_unwind(|| run_cell(head_kind, target, spot, kind, op))
                {
                    let why = panic.downcast_ref::<String>().cloned().unwrap_or_default();
                    failed.lock().unwrap().push(format!(
                        "HEAD {head_kind}, target {target}, own {kind} at {spot}, {op}: {why}"
                    ));
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(
        failed.is_empty(),
        "{} of {} cells:\n{}",
        failed.len(),
        cells.len(),
        failed.join("\n")
    );
}

/// A submodule that the move replaces is in the way as a whole. One whose `.git` only points to its data is not moved:
/// `--abort` refuses before it changes anything.
#[test]
fn a_submodule_that_a_later_commit_replaces_is_never_looked_past() {
    let (fx, id, ws) = cell("submodule", "file");
    solve(&ws, "f", "both\n");
    let data = fx.path.join("data");
    let sub = ws.join("a/q");
    let out = Command::new("git")
        .current_dir(&sub)
        .args(["init", "-q", "--separate-git-dir"])
        .arg(&data)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    std::fs::write(sub.join("own"), "own\n").unwrap();
    let before = (head(&ws), record_refs(&fx));
    let message = refused(&fx.path, &["resolve", &id, "--done"], "resolve-in-the-way");
    assert!(message.contains("a/q"), "{message}");
    let message = refused(
        &fx.path,
        &["resolve", &id, "--abort"],
        "resolve-unsupported",
    );
    assert!(message.contains("submodule deinit -- a/q"), "{message}");
    assert_eq!((head(&ws), record_refs(&fx)), before);
    assert_eq!(read(&sub, "own"), "own\n");
    // a refused `--abort` leaves no backup behind, so that it pushes no older one out
    assert_eq!(backups(&fx, &id), Vec::<String>::new());
    // emptied as `deinit` leaves it, nothing is in the way
    clear(&sub);
    std::fs::create_dir(&sub).unwrap();
    change(&fx.path, &["resolve", &id, "--abort"], 0);
}

#[test]
fn a_repository_deeper_in_a_replaced_folder_is_in_the_way_as_a_whole() {
    let (fx, id, ws) = cell("folder", "file");
    solve(&ws, "f", "both\n");
    let inner = ws.join("a/q/in");
    std::fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "-q"]);
    std::fs::write(inner.join("own"), "own\n").unwrap();
    let message = refused(&fx.path, &["resolve", &id, "--done"], "resolve-in-the-way");
    assert!(
        message.contains("a/q/in") && !message.contains(".git"),
        "{message}"
    );
    let done = change(&fx.path, &["resolve", &id, "--abort"], 0);
    let to = moved_to(&done);
    assert_eq!(read(&to, "a/q/in/own"), "own\n", "{done}");
    assert!(to.join("a/q/in/.git/HEAD").exists(), "{done}");
}

#[test]
fn a_file_in_place_of_the_folder_of_a_conflict_file_is_named() {
    let (fx, id, ws) = cell("conflict", "file");
    clear(&ws.join("a"));
    std::fs::write(ws.join("a"), "own\n").unwrap();
    let doc = change(&fx.path, &["resolve", &id, "--done"], 2);
    assert_eq!(doc["error"]["code"], "resolve-in-the-way", "{doc}");
    let message = doc["error"]["message"].as_str().unwrap();
    assert!(message.contains("overwritten: a;"), "{message}");
    assert_eq!(read(&ws, "a"), "own\n");
}

#[test]
fn a_folder_that_cannot_be_read_is_named() {
    use std::os::unix::fs::PermissionsExt;
    let (fx, id, ws) = later_file();
    solve(&ws, "g", "both\n");
    let folder = ws.join("w");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("own"), "own\n").unwrap();
    let allow = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    allow(0o000);
    // nothing is forbidden to root
    if std::fs::read_dir(&folder).is_ok() {
        allow(0o755);
        return;
    }
    let done = change(&fx.path, &["resolve", &id, "--done"], 2);
    let abort = change(&fx.path, &["resolve", &id, "--abort"], 2);
    let backups = backups(&fx, &id);
    allow(0o755);
    for (doc, code) in [
        (&done, "resolve-in-the-way"),
        (&abort, "resolve-unsupported"),
    ] {
        assert_eq!(doc["error"]["code"], code, "{doc}");
        let message = doc["error"]["message"].as_str().unwrap();
        assert!(message.contains(" w"), "{message}");
    }
    assert_eq!(backups, Vec::<String>::new());
    let out = change(&fx.path, &["resolve", &id, "--abort"], 0);
    assert_eq!(read(&moved_to(&out), "w/own"), "own\n", "{out}");
}

#[test]
fn abort_refuses_a_file_it_cannot_move_out_of_its_folder_before_it_keeps_anything() {
    use std::os::unix::fs::PermissionsExt as _;
    // a file below a folder of the worktree, and one directly in its root
    for (path, folder) in [("q/x", "q"), ("x", "")] {
        let fx = repo();
        let (id, ws, _) = saved(&fx, "f", &FILE.replace("two", "mine"));
        git(&fx.path, &["mv", "f", "g"]);
        upstream(&fx, "g", &FILE.replace("two", "upstream"));
        change(&fx.path, &["rebase", &id], 0);
        let locked = ws.join(folder);
        std::fs::create_dir_all(&locked).unwrap();
        commit(&ws, path, "saved\n", "Add a file");
        change(&ws, &["save", &id], 0);
        change(&fx.path, &["resolve", &id], 0);
        solve(&ws, "g", "both\n");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::write(ws.join(path), "own\n").unwrap();
        let mode = |mode| {
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        mode(0o555);
        let out = stw(&fx.path, &["resolve", &id, "--abort", "--json"]);
        let kept = backups(&fx, &id);
        mode(0o755);
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["error"]["code"], "resolve-unsupported", "{doc}");
        let message = doc["error"]["message"].as_str().unwrap();
        let named = if folder.is_empty() {
            format!("the worktree {} is not writable", real(&ws).display())
        } else {
            format!("the folder {folder} is not writable")
        };
        assert!(
            message.contains(path) && message.contains(&named),
            "{message}"
        );
        assert!(kept.is_empty(), "{kept:?}");
        assert_eq!(read(&ws, path), "own\n");
        change(&fx.path, &["resolve", &id, "--abort"], 0);
    }
}

#[test]
fn reopening_with_unreadable_conflict_history_reports_a_read_failure() {
    let (fx, id, _) = conflicted();
    change(&fx.path, &["resolve", &id], 0);
    git(
        &fx.path,
        &[
            "update-ref",
            &format!("refs/stw/data/conflicts/{id}"),
            "HEAD",
        ],
    );
    let doc = change(&fx.path, &["resolve", &id], 1);
    assert_eq!(doc["outcome"], "failed", "{doc}");
}
